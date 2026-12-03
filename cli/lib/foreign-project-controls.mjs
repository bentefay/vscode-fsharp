// Explicit qualification only. Copies existing foreign binaries; never builds
// or mutates Cosmos, and never adopts a synthesized evaluated project model.
import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile, copyFile, unlink } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { exec, root } from './process.mjs';

export async function foreignProjectStaleness() {
  const output = path.resolve(process.env.FSHARP_CONTEXT_OUTPUT);
  await mkdir(output, { recursive: false });
  const modelFile = path.resolve(process.env.FSHARP_CONTEXT_MODEL);
  const helper = path.resolve(process.env.FSHARP_CONTEXT_HELPER);
  const backend = path.resolve(process.env.FSHARP_BACKEND_PATH || path.join(root, 'target/release/fsharp-navigator'));
  const dotnet = process.env.FSHARP_NAVIGATOR_DOTNET || 'dotnet';
  const sha = bytes => createHash('sha256').update(bytes).digest('hex');
  const model = JSON.parse(await readFile(modelFile, 'utf8'));
  assert.equal(model.assemblyOwnershipVersion, 1);
  const refs = [...new Set(model.projects.flatMap(p => p.assemblyReferences))];
  const owned = [...new Set(model.projects.flatMap(p => p.sourceAssemblyPaths))];
  const names = new Set(['Common.ErxService.dll', 'Common.HealthIdentifierService.dll']);
  const foreign = refs.filter(file => names.has(path.basename(file)));
  assert.equal(foreign.length, 2, 'Expected the two effective compiler-selected foreign images');
  const copies = new Map();
  for (const file of foreign) {
    assert(!owned.includes(file));
    const copy = path.join(output, path.basename(file));
    await copyFile(file, copy);
    copies.set(file, copy);
  }
  const report = { kind: 'foreign-binary-native-import-staleness', rows: [], operations: [],
    model: modelFile, modelSha256: sha(await readFile(modelFile)),
    helperSha256: sha(await readFile(helper)), nativeSha256: sha(await readFile(backend)),
    originals: await Promise.all(foreign.map(async file => ({path: file, sha256: sha(await readFile(file)), copy: copies.get(file)}))),
    scope: 'Private copies of actual selected C# images; native artifact import in separate processes, not navigation/restart acceptance',
    cosmosInputsModified: false };
  async function measured(command, args, label, input) {
    const measurement = {label, command, args};
    report.operations.push(measurement);
    try {
      const result = await exec(command, args, { capture: true, timeout: 120000, measurement, input });
      await writeFile(path.join(output, label+'.log'), result+'\n');
      return result;
    } catch (error) {
      await writeFile(path.join(output, label+'.log'), String(error)+'\n');
      throw error;
    }
  }
  const artifact = path.join(output, 'builtins.json');
  try {
    report.dotnetInfo = await measured(dotnet, ['--info'], 'toolchain');
    const response = JSON.parse(await measured(dotnet, [helper, '--once'], 'export-private-images', JSON.stringify({id: 1,
      method: 'metadata/environment', params: {referencePaths: refs.map(file => copies.get(file) || file),
        workspaceAssemblyPaths: owned, outputPath: artifact}})+'\n'));
    assert(!response.error, JSON.stringify(response.error));
    assert.equal(response.result.outputPath, artifact);
    report.producer = response.result.producer;
    for (const copy of copies.values()) {
      const witness = response.result.inputHashes.find(row => row.path === copy);
      report.rows.push({case: 'copied-effective-image-witness:'+path.basename(copy), passed: witness?.sha256 === sha(await readFile(copy))});
    }
    async function replay(label, accept) {
      let accepted = false, diagnostic = '';
      try {
        await measured(backend, ['metadata', 'prepare', 'environment', artifact, path.join(output, label+'.fnmeta')], label);
        accepted = true;
      } catch (error) { diagnostic = String(error); }
      report.rows.push({case: label, passed: accept ? accepted : !accepted && /stale|Cannot stat|No such file/i.test(diagnostic), accepted, diagnostic});
    }
    await replay('fresh-import', true);
    await replay('independent-process-import', true);
    for (const copy of copies.values()) {
      const original = await readFile(copy);
      const name = path.basename(copy);
      try {
        await writeFile(copy, Buffer.concat([original, Buffer.from('\nchanged declaration image\n')]));
        await replay(name+'-changed', false);
        await replay(name+'-changed-independent-process', false);
        await unlink(copy);
        await replay(name+'-missing', false);
        await replay(name+'-missing-independent-process', false);
      } finally { await writeFile(copy, original); }
      await replay(name+'-restored', true);
    }
    for (const original of report.originals) assert.equal(sha(await readFile(original.path)), original.sha256);
  } catch (error) { report.error = String(error); }
  report.passed = !report.error && report.rows.length === 14 && report.rows.every(row => row.passed);
  await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2)+'\n');
  console.log(JSON.stringify({passed: report.passed, observations: report.rows.length, error: report.error,
    failedCases: report.rows.filter(row => !row.passed).map(row => row.case)}));
  assert(report.passed, 'Foreign binary native import staleness controls failed');
}
