import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, existsSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
function fixture(t, model) {
  const directory = mkdtempSync(path.join(tmpdir(), 'prepare-context-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const helper = path.join(directory, 'helper.cjs');
  const calls = path.join(directory, 'calls.jsonl');
  const modelPath = path.join(directory, 'model.json');
  writeFileSync(modelPath, JSON.stringify(model));
  writeFileSync(helper, `const fs=require('node:fs');let text='';process.stdin.on('data',c=>text+=c);process.stdin.on('end',()=>{const q=JSON.parse(text);fs.appendFileSync(${JSON.stringify(calls)},q.method+'\\n');process.stdout.write(JSON.stringify({id:q.id,result:${JSON.stringify(model)}})+'\\n');});`);
  const run = (...args) => spawnSync(process.execPath, [path.join(root, 'cli/bin/run.mjs'), ...args, '--helper', helper], {
    cwd: root, env: { ...process.env, FSHARP_NAVIGATOR_DOTNET: process.execPath }, encoding: 'utf8', timeout: 10000,
  });
  return { directory, helper, calls, modelPath, run };
}
const rejected = { completeness: 'exact', projects: [{ path: '/fixture/P.fsproj', membershipReusable: false,
  membershipDiagnostics: ['Unsupported startup selector: LOCALE_ARCHIVE'] }] };

test('ordinary prepare never rewrites an existing generation when evaluation fails', t => {
  const f = fixture(t, rejected);
  const output = path.join(f.directory, 'generation');
  mkdirSync(output);
  const original = '{"lastValidGeneration":true}\n';
  writeFileSync(path.join(output, 'projects.json'), original);
  writeFileSync(path.join(output, 'settings.json'), original);
  const result = f.run('prepare', '--root', f.directory, '--out', output);
  assert.notEqual(result.status, 0);
  assert.equal(readFileSync(path.join(output, 'projects.json'), 'utf8'), original);
  assert.equal(readFileSync(path.join(output, 'settings.json'), 'utf8'), original);
  assert.equal(existsSync(f.calls), false, 'existing generations must be refused before launching a helper');
});

test('incomplete project graphs never reach metadata exports or settings', t => {
  const f = fixture(t, { completeness: 'unavailable', projects: [], diagnostics: ['Project /fixture/B.fsproj: missing assets'] });
  for (const phase of ['environment', 'export']) {
    const result = f.run('libraries', phase, '--root', f.directory, '--model', f.modelPath, '--output', path.join(f.directory, phase+'.json'));
    assert.notEqual(result.status, 0);
    assert.match(result.stdout + result.stderr, /incomplete project graph/i);
    assert.equal(existsSync(f.calls), false);
  }
  const result = f.run('prepare', '--root', f.directory, '--out', path.join(f.directory, 'generation'));
  assert.notEqual(result.status, 0);
  assert.match(result.stdout + result.stderr, /missing assets/);
  assert.equal(readFileSync(f.calls, 'utf8'), 'workspace/evaluate\n');
  assert.equal(existsSync(path.join(f.directory, 'generation/settings.json')), false);
});

test('evaluation preserves partial diagnostics and reports failure to callers', t => {
  const model = { completeness: 'unavailable', projects: [], diagnostics: ['Project /fixture/B.fsproj: missing assets'] };
  const f = fixture(t, model);
  const output = path.join(f.directory, 'result.json');
  const result = f.run('projects', 'evaluate', '--root', f.directory, '--output', output);
  assert.notEqual(result.status, 0);
  assert.deepEqual(JSON.parse(readFileSync(output, 'utf8')), model);
  assert.match(result.stdout + result.stderr, /missing assets/);
});

test('unsupported profile diagnostics cannot emit editor settings', t => {
  const f = fixture(t, rejected);
  const output = path.join(f.directory, 'generation');
  const result = f.run('prepare', '--root', f.directory, '--out', output);
  assert.notEqual(result.status, 0);
  assert.match(result.stdout + result.stderr, /LOCALE_ARCHIVE/);
  assert.deepEqual(JSON.parse(readFileSync(path.join(output, 'projects.json'), 'utf8')), rejected);
  assert.equal(readFileSync(f.calls, 'utf8'), 'workspace/evaluate\n');
  assert.equal(existsSync(path.join(output, 'settings.json')), false);
});
