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

test('shared preparation cannot hide a partial inventory behind an exact job receipt', t => {
  const f = fixture(t, {});
  const library = path.join(f.directory, 'Library.dll');
  writeFileSync(library, 'fixture');
  const model = { completeness: 'exact', projects: [{ path: path.join(f.directory, 'P.fsproj'), membershipReusable: true,
    environmentCertificate: { version: 4, contract: 'dotnet-msbuild-observed-v4' },
    assemblyReferences: [library], workspaceAssemblyReferences: [] }] };
  const producer = { contract: 'fsharp-navigator.binary-facts', algorithmId: 'binary-facts-v2',
    runtime: '.NET 10.0.11', compilerProfile: {
      assemblyIdentity: 'FSharp.Compiler.Service, Version=43.12.400.0, Culture=neutral, PublicKeyToken=b03f5f7f11d50a3a',
      informationalVersion: '43.12.400-servicing.26379.115+14fbf8d5271c98133561eb55185fdb05b286f578' },
    componentVersions: { declarations: 2, typeNames: 1, scopeNames: 1, termNames: 1, xmlDocumentation: 2, xmlSelection: 1, callables: 1 },
    implementationHashes: [{ role: 'exporter', sha256: '0'.repeat(64) }, { role: 'fcs', sha256: '1'.repeat(64) }] };
  writeFileSync(f.helper, `const fs=require('node:fs'),path=require('node:path');let text='';process.stdin.on('data',c=>text+=c);process.stdin.on('end',()=>{
    const q=JSON.parse(text),producer=${JSON.stringify(producer)};let result=${JSON.stringify(model)};
    if(q.method==='metadata/prepare-experimental') {
      const out=q.params.outputDirectory;fs.mkdirSync(out,{recursive:true});
      const environment={schemaVersion:3,factsVersion:2,metadataCertificateVersion:1,producer,kind:'builtin-environment',
        environmentCoverageVersion:1,certificateScope:'scoped-external-declaration-inventory-v1',completeness:'partial',unknownDomains:[{}],
        typeNameInventory:'known-external-type-declarations',scopeNameInventory:'known-external-namespace-and-module-declarations',termNameInventory:'known-external-expression-bindings'};
      fs.writeFileSync(path.join(out,'builtins.json'),JSON.stringify(environment));fs.writeFileSync(path.join(out,'libraries.json'),'{}');
      result={schemaVersion:2,metadataCertificateVersion:1,producer,kind:'experimental-shared-binary-preparation',completeness:'exact',
        importCount:1,sourceProjectChecks:0,outputDirectory:out,catalogPath:path.join(out,'libraries.json'),environmentPath:path.join(out,'builtins.json'),catalogSymbols:1,catalogShards:1};
    }
    process.stdout.write(JSON.stringify({id:q.id,result})+'\\n');
  });`);
  for (const native of [false, true]) {
    const out = path.join(f.directory, native ? 'native-generation' : 'json-generation');
    const result = f.run('prepare', '--root', f.directory, '--out', out, '--experimental-shared-context',
      ...(native ? ['--native-index', '--backend', path.join(f.directory, 'must-not-launch')] : []));
    assert.notEqual(result.status, 0);
    assert.match(result.stdout + result.stderr, /shared.*(?:partial|complete inventory)/i);
    assert.equal(existsSync(path.join(out, 'settings.json')), false);
  }
});
