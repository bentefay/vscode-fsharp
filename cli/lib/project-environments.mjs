import { access, mkdir, mkdtemp, readFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import path from 'node:path';

export const defaultImportNames = ['Some', 'None', 'ValueSome', 'ValueNone', 'option', 'voption', 'int', 'string'];
const digest = bytes => createHash('sha256').update(bytes).digest('hex');
const canonical = value => Array.isArray(value) ? `[${value.map(canonical).join(',')}]`
  : value && typeof value === 'object' ? `{${Object.keys(value).sort().map(key => `${JSON.stringify(key)}:${canonical(value[key])}`).join(',')}}`
  : JSON.stringify(value);
const same = (left, right) => canonical(left) === canonical(right);

// Generation publication stays with the caller. No reuse across projects,
// identity aliases, helper on query, or source-project build is introduced.
export async function exportProjectEnvironments({model, modelFile, filename, timeout, request, validateContract, validateCoverage, prepareNative, validateIndex, writeJson}) {
  if (!model.projects.length || model.projects.length > 256) throw new Error('Project import context limit exceeded (1–256).');
  const variants = model.projects.map(project => JSON.stringify([project.path, project.targetFramework, project.configuration]));
  if (new Set(variants).size !== variants.length) throw new Error('Duplicate evaluated project variants.');
  const modelBytes = await readFile(modelFile);
  if (!same(JSON.parse(modelBytes), model)) throw new Error('Evaluated model changed before scoped import.');
  try { await access(filename); throw new Error('Project import index already exists; use a new generation.'); }
  catch (error) { if (error.code !== 'ENOENT') throw error; }
  await mkdir(path.dirname(filename), {recursive: true});
  const directory = await mkdtemp(path.join(path.dirname(filename), 'contexts-'));
  const deadline = Date.now() + timeout;
  const contexts = [];
  const report = {kind: 'project-import-preparation', evaluatedModel: {path: modelFile, sha256: digest(modelBytes)},
    catalogCoverage: 'unavailable: project-specific catalog applicability is not yet certified', projects: [],
    sourceProjectChecks: 0, crossContextReuse: false};
  const reportFile = path.join(directory, 'report.json');
  const remaining = () => {
    const value = deadline - Date.now();
    if (value < 1) throw new Error('Project import preparation deadline exceeded.');
    return value;
  };
  for (const [index, project] of model.projects.entries()) {
    const row = {projectPath: project.path, targetFramework: project.targetFramework, configuration: project.configuration, passed: false};
    report.projects.push(row);
    try {
      remaining();
      const effective = [...new Set((project.compilerArgs || []).filter(arg => arg.startsWith('-r:') || arg.startsWith('--reference:'))
        .map(arg => path.resolve(path.dirname(project.path), arg.slice(arg.indexOf(':') + 1).trim().replace(/^"|"$/g, ''))))];
      if (!same(effective, project.assemblyReferences)) throw new Error('Ordered compiler references disagree with evaluated assembly paths.');
      const exclusions = project.workspaceAssemblyReferences;
      if (new Set(exclusions).size !== exclusions.length) throw new Error('Duplicate source exclusions.');
      const own = new Set(exclusions);
      const references = [];
      for (const file of effective) {
        try { await access(file); references.push(file); }
        catch (error) { if (error.code !== 'ENOENT' || !own.has(file)) throw error; }
      }
      const importContext = {requestedReferencePaths: effective, sourceExcludedAssemblyPaths: exclusions, requestedNames: defaultImportNames};
      const childDirectory = path.join(directory, String(index).padStart(4, '0'));
      await mkdir(childDirectory);
      const outputPath = path.join(childDirectory, 'builtins.json');
      const response = await request({referencePaths: references, workspaceAssemblyPaths: exclusions, importContext, outputPath}, remaining(), project);
      if (response.outputPath !== outputPath) throw new Error('Helper did not confirm the streamed project environment.');
      const environment = JSON.parse(await readFile(outputPath));
      if (environment.schemaVersion !== 4 || environment.importContextVersion !== 1 || !same(environment.importContext, importContext)) {
        throw new Error('Helper did not certify the exact project import request.');
      }
      await validateContract(environment);
      validateCoverage(environment, {projects: [project]});
      const prepared = path.join(childDirectory, 'builtins.fnmeta');
      await prepareNative(outputPath, prepared, remaining(), project);
      contexts.push({projectPath: project.path, targetFramework: project.targetFramework, configuration: project.configuration,
        environmentPath: path.relative(path.dirname(filename), prepared), environmentSha256: digest(await readFile(prepared))});
      Object.assign(row, {passed: true, externalReferences: project.referenceBindings.filter(binding => !binding.isWorkspace).length,
        completeness: environment.completeness, unknownDomains: environment.unknownDomains || [],
        environmentPath: prepared, environmentSha256: contexts.at(-1).environmentSha256});
    } catch (error) {
      row.error = String(error);
      if (error.cancelled) {
        report.cancelled = true;
        for (const skipped of model.projects.slice(index + 1)) report.projects.push({projectPath: skipped.path,
          targetFramework: skipped.targetFramework, configuration: skipped.configuration, passed: false, error: 'Not attempted: preparation cancelled.'});
        await writeJson(reportFile, report);
        break;
      }
    }
    await writeJson(reportFile, report);
  }
  report.modelUnchanged = digest(await readFile(modelFile)) === report.evaluatedModel.sha256;
  report.passed = report.modelUnchanged && report.projects.every(row => row.passed);
  await writeJson(reportFile, report);
  if (!report.passed) throw new Error(`Project import preparation failed; no settings were generated. See ${reportFile}. ${report.projects.filter(row => !row.passed).map(row => `${row.projectPath}: ${row.error}`).join('; ')}`);
  const manifest = {schemaVersion: 1, kind: 'project-import-environments', contextVersion: 1, evaluatedModel: report.evaluatedModel, contexts};
  if (Buffer.byteLength(JSON.stringify(manifest, null, 2) + '\n') > 1024 * 1024) throw new Error('Project import index exceeds 1 MiB.');
  await writeJson(filename, manifest);
  try { await validateIndex(filename, remaining()); }
  catch (error) {
    report.passed = false; report.indexValidationError = String(error);
    await writeJson(reportFile, report);
    throw error;
  }
  return {...report, reportFile, contextCount: contexts.length};
}
