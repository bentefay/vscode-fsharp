import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { exec } from './process.mjs';
import { defaultImportNames } from './project-environments.mjs';

export async function projectImportHeaders() {
  const output = path.resolve(process.env.FSHARP_CONTEXT_OUTPUT);
  await mkdir(output);
  const helper = path.resolve(process.env.FSHARP_CONTEXT_HELPER);
  const fixture = JSON.parse(await readFile(path.join(process.env.FSHARP_CONTEXT_FIXTURE, 'report.json')));
  assert(fixture.passed);
  const sha = bytes => createHash('sha256').update(bytes).digest('hex');
  const variants = fixture.variants;
  for (const row of variants) assert.equal(sha(await readFile(row.path)), row.sha256);
  const image = variants[0].path;
  const absent = path.join(output, 'absent-source.dll');
  const context = (references, exclusions = []) => ({requestedReferencePaths: references, sourceExcludedAssemblyPaths: exclusions, requestedNames: defaultImportNames});
  const cases = variants.map((variant, i) => ({label: 'divergent-consumer-'+i, references: [variant.path], exclusions: [],
    context: context([variant.path]), expectedType: i === 0 ? 'C.FixtureClass' : 'C.DifferentTag'}));
  cases.push(
    {label: 'absent-owned-retained', references: [image], exclusions: [absent], context: context([image, absent], [absent]), expectedType: 'C.FixtureClass'},
    {label: 'omitted-effective-image', references: [image], exclusions: [], context: context([absent]), reject: true},
    {label: 'missing-external-image', references: [image], exclusions: [], context: context([image, absent]), reject: true},
    {label: 'exclusion-disagrees', references: [image], exclusions: [], context: context([image], [absent]), reject: true},
    {label: 'duplicate-effective-path', references: [image], exclusions: [], context: context([image, image]), reject: true},
    {label: 'names-disagree', references: [image], exclusions: [], context: {...context([image]), requestedNames: ['Tag']}, reject: true},
    {label: 'noncanonical-effective-path', references: [image], exclusions: [], context: context([path.dirname(image)+'/../'+path.basename(path.dirname(image))+'/C.dll']), reject: true},
  );
  const report = {kind: 'authored-project-import-headers', helperSha256: sha(await readFile(helper)), rows: [], operations: [],
    scope: 'Producer applicability headers and divergent image inventories; native index/source selection is a separate gate'};
  for (const test of cases) {
    const measurement = {label: test.label}; report.operations.push(measurement);
    let passed = false, diagnostic;
    try {
      const outputPath = path.join(output, test.label+'.json');
      const text = await exec(process.env.FSHARP_NAVIGATOR_DOTNET || 'dotnet', [helper, '--once'], {capture: true, timeout: 120000, measurement,
        input: JSON.stringify({id: 1, method: 'metadata/environment', params: {referencePaths: test.references,
          workspaceAssemblyPaths: test.exclusions, importContext: test.context, outputPath}})+'\n'});
      const response = JSON.parse(text);
      await writeFile(path.join(output, test.label+'.log'), text);
      if (test.reject) { assert(response.error, 'Malformed applicability must refuse'); diagnostic = response.error.message; }
      else {
        assert(!response.error, JSON.stringify(response.error));
        const artifact = JSON.parse(await readFile(outputPath));
        assert.equal(artifact.schemaVersion, 4);
        assert.equal(artifact.importContextVersion, 1);
        assert.deepEqual(artifact.importContext, test.context);
        const names = Object.values(artifact.typeNames).flat().map(row => row.identity.fullName).filter(name => name.startsWith('C.'));
        assert.deepEqual(names, [test.expectedType]);
        assert(artifact.referenceBindings.some(row => row.path === test.references[0] && !row.isWorkspace));
      }
      passed = true;
    } catch (error) { diagnostic = String(error); }
    report.rows.push({case: test.label, passed, diagnostic});
    await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2)+'\n');
  }
  report.passed = report.rows.every(row => row.passed);
  await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2)+'\n');
  console.log(JSON.stringify({passed: report.passed, observations: report.rows.length, failures: report.rows.filter(row => !row.passed)}));
  assert(report.passed, 'Scoped producer headers are not qualified');
}
