// Early actual binary-selection gate; does not publish scoped metadata or
// establish source-edge applicability for the older immutable input model.
import assert from 'node:assert/strict';
import { access, mkdir, readFile, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { exec } from './process.mjs';
import { defaultImportNames } from './project-environments.mjs';

export async function projectImportFeasibility() {
  const output = path.resolve(process.env.FSHARP_CONTEXT_OUTPUT);
  await mkdir(output, {recursive: false});
  const modelFile = path.resolve(process.env.FSHARP_CONTEXT_MODEL);
  const helper = path.resolve(process.env.FSHARP_CONTEXT_HELPER);
  const sha = bytes => createHash('sha256').update(bytes).digest('hex');
  const modelBytes = await readFile(modelFile);
  const model = JSON.parse(modelBytes);
  const allProjects = process.env.FSHARP_CONTEXT_ALL_PROJECTS === '1';
  const scoped = process.env.FSHARP_CONTEXT_SCOPED === '1';
  const names = allProjects ? model.projects.map(project => project.name) : ['Common.Application.Tests', 'Common.Domain.Tests'];
  const projects = names.map(name => {
    const candidates = model.projects.filter(project => project.name === name);
    assert.equal(candidates.length, 1, 'Expected unique actual project '+name);
    return candidates[0];
  });
  const report = {kind: 'actual-project-import-feasibility', model: modelFile,
    modelSha256: sha(modelBytes), helperSha256: sha(await readFile(helper)),
    rows: [], operations: [], expectedProjects: names,
    scope: `${allProjects ? 'Every model project' : 'Two conflicting actual reference selections'}; ${scoped ? 'schema4 applicability headers' : 'legacy unscoped inventories'}; no native publication/applicability or source compilation`,
    cosmosInputsModified: false};
  try {
    for (const project of projects) {
      const own = new Set(scoped ? project.workspaceAssemblyReferences : project.referenceBindings.filter(binding => binding.isWorkspace).map(binding => binding.path));
      const references = [];
      for (const file of project.assemblyReferences) {
        try { await access(file); references.push(file); }
        catch (error) { if (error.code !== 'ENOENT' || !own.has(file)) throw error; }
      }
      const outputPath = path.join(output, project.name+'.json');
      const measurement = {method: 'metadata/environment', projectPath: project.path};
      report.operations.push(measurement);
      const importContext = scoped ? {requestedReferencePaths: project.assemblyReferences, sourceExcludedAssemblyPaths: project.workspaceAssemblyReferences, requestedNames: defaultImportNames} : undefined;
      const text = await exec(process.env.FSHARP_NAVIGATOR_DOTNET || 'dotnet', [helper, '--once'], {
        capture: true, timeout: 120000, measurement, input: JSON.stringify({id: 1, method: 'metadata/environment',
          params: {referencePaths: references, workspaceAssemblyPaths: [...own], importContext, outputPath}})+'\n'});
      await writeFile(path.join(output, project.name+'.log'), text+'\n');
      const response = JSON.parse(text);
      assert(!response.error, JSON.stringify(response.error));
      assert.equal(response.result.outputPath, outputPath);
      if (scoped) {
        assert.equal(response.result.schemaVersion, 4);
        assert.equal(response.result.importContextVersion, 1);
        assert.deepEqual(response.result.importContext, importContext);
      }
      const selected = new Map(response.result.referenceBindings.map(binding => [binding.path, binding]));
      const witnesses = new Set(response.result.inputHashes.map(input => input.path));
      const uncovered = project.referenceBindings.filter(binding => !binding.isWorkspace &&
        (!selected.has(binding.path) || selected.get(binding.path).isWorkspace
         || selected.get(binding.path).identity !== binding.identity || !witnesses.has(binding.path)));
      report.rows.push({projectPath: project.path, targetFramework: project.targetFramework, configuration: project.configuration,
        passed: uncovered.length === 0, orderedRequestedReferences: references, sourceExclusions: [...own], importContext,
        externalReferences: project.referenceBindings.filter(binding => !binding.isWorkspace).length,
        uncovered: uncovered.map(binding => ({required: binding,
          selectedSameIdentity: response.result.referenceBindings.filter(candidate => candidate.identity === binding.identity)})),
        completeness: response.result.completeness, unknownDomains: response.result.unknownDomains || [],
        environment: outputPath, environmentSha256: sha(await readFile(outputPath)), producer: response.result.producer});
      await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2)+'\n');
      if (uncovered.length) break;
    }
    assert.equal(sha(await readFile(modelFile)), report.modelSha256, 'Immutable model changed');
  } catch (error) { report.error = String(error); }
  report.passed = !report.error && report.rows.length === projects.length && report.rows.every(row => row.passed);
  await writeFile(path.join(output, 'report.json'), JSON.stringify(report, null, 2)+'\n');
  console.log(JSON.stringify({passed: report.passed, projects: report.rows.length, error: report.error,
    uncovered: report.rows.map(row => ({project: row.projectPath, images: row.uncovered.length}))}));
  assert(report.passed, 'Separate actual import feasibility is not established');
}
