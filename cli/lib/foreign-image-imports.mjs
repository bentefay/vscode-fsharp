// Authored two-consumer metadata oracle. No project evaluation or compilation.
import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { exec } from './process.mjs';

export async function foreignImageImports() {
  const output = path.resolve(process.env.FSHARP_CONTEXT_OUTPUT);
  await mkdir(output, {recursive: false});
  const fixture = JSON.parse(await readFile(path.join(process.env.FSHARP_CONTEXT_FIXTURE, 'report.json'), 'utf8'));
  assert.equal(fixture.kind, 'authored-divergent-project-metadata-images');
  assert.equal(fixture.passed, true);
  const sha = bytes => createHash('sha256').update(bytes).digest('hex');
  for (const variant of fixture.variants) assert.equal(sha(await readFile(variant.path)), variant.sha256);
  const helper = path.resolve(process.env.FSHARP_CONTEXT_HELPER);
  const dotnet = process.env.FSHARP_NAVIGATOR_DOTNET || 'dotnet';
  const byName = new Map(fixture.variants.map(row => [path.basename(path.dirname(row.path)), row]));
  const report = {kind: 'authored-divergent-consumer-imports', rows: [], operations: [],
    fixture: process.env.FSHARP_CONTEXT_FIXTURE, helperSha256: sha(await readFile(helper)),
    scope: 'Separate metadata requests model two consumer selections; native project applicability is not implemented by this control',
    dotnetInfo: await exec(dotnet, ['--info'], {capture: true})};
  const cases = [
    ['consumer-a-v1', ['a-v1'], ['C.FixtureClass']],
    ['consumer-b-v1', ['b-v1'], ['C.DifferentTag']],
    ['consumer-b-v2', ['b-v2'], ['C.DifferentTag']],
    ['union-equal-identity-different-exports', ['a-v1', 'b-v1'], ['C.FixtureClass', 'C.DifferentTag']],
    ['union-different-version-different-exports', ['a-v1', 'b-v2'], ['C.FixtureClass', 'C.DifferentTag']],
  ];
  for (const [label, variants, expected] of cases) {
    const references = variants.map(name => byName.get(name).path);
    const artifact = path.join(output, label+'.json');
    const measurement = {label, referencePaths: references};
    report.operations.push(measurement);
    let selected = [], names = [], diagnostic = '';
    try {
      const text = await exec(dotnet, [helper, '--once'], {capture: true, timeout: 120000, measurement,
        input: JSON.stringify({id: 1, method: 'metadata/environment', params: {
          referencePaths: references, workspaceAssemblyPaths: [], outputPath: artifact}})+'\n'});
      await writeFile(path.join(output, label+'.log'), text+'\n');
      const response = JSON.parse(text);
      if (response.error) diagnostic = response.error.message;
      else {
        assert.equal(response.result.outputPath, artifact);
        const environment = JSON.parse(await readFile(artifact, 'utf8'));
        selected = environment.referenceBindings.filter(row => row.assemblyName === 'C');
        names = Object.values(environment.typeNames).flat().map(row => row.identity.fullName).filter(name => name.startsWith('C.')).sort();
        assert(references.every(file => environment.inputHashes.some(row => row.path === file)), 'Every requested image must be byte-witnessed');
      }
    } catch (error) { diagnostic = String(error); }
    const covered = references.every(file => selected.some(row => row.path === file));
    const passed = !diagnostic && covered && JSON.stringify(names) === JSON.stringify([...expected].sort());
    report.rows.push({case: label, passed, requiredPaths: references, expectedTypes: expected, selectedBindings: selected, actualTypes: names, diagnostic});
    await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2)+'\n');
  }
  report.passed = report.rows.every(row => row.passed);
  await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2)+'\n');
  console.log(JSON.stringify({passed: report.passed, observations: report.rows.length,
    failedCases: report.rows.filter(row => !row.passed).map(row => row.case)}));
  assert(report.passed, 'Required divergent-consumer metadata coverage is not established');
}
