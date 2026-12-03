import { Command, Option } from 'clipanion';
import { access, mkdir, mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { exec, root } from '../lib/process.mjs';
import { exportProjectEnvironments } from '../lib/project-environments.mjs';

const absolute = file => path.resolve(process.env.FN_INVOCATION_CWD || root, file);
function scopedEnvironment(artifact) {
  return [3, 4].includes(artifact.schemaVersion) && artifact.kind === 'builtin-environment'
    && artifact.environmentCoverageVersion === 1 && artifact.certificateScope === 'scoped-external-declaration-inventory-v1'
    && artifact.completeness === 'partial' && Array.isArray(artifact.unknownDomains)
    && artifact.unknownDomains.length > 0 && artifact.unknownDomains.length <= 256;
}
// Early workflow check; Rust independently enforces this semantic policy before
// accepting facts. Provenance is not authentication of an untrusted producer.
let nixMetadataProfile;
async function requireMetadataContract(artifact) {
  const producer = artifact.producer;
  nixMetadataProfile ||= JSON.parse(await readFile(path.join(root, 'semantic/profiles/nix-sdk404-linux-x64.json'), 'utf8'));
  const profile = nixMetadataProfile;
  const nix = producer?.runtime === `.NET ${profile.runtimeVersion}` && producer.runtimeProfile === profile.profile
    && producer.compilerProfile?.assemblyIdentity === profile.compilerProfile.assemblyIdentity
    && producer.compilerProfile?.informationalVersion === profile.compilerProfile.informationalVersion
    && producer.implementationHashes?.some(row => row.role === 'fcs' && row.sha256 === profile.compilerProfile.sha256)
    && producer.runtimeImplementationHashes?.length === profile.files.length
    && profile.files.every(expected => producer.runtimeImplementationHashes.filter(row => row.path === expected.path && row.sha256 === expected.sha256).length === 1);
  const legacy = producer?.runtime === '.NET 10.0.11'
    && producer.compilerProfile?.assemblyIdentity === 'FSharp.Compiler.Service, Version=43.12.400.0, Culture=neutral, PublicKeyToken=b03f5f7f11d50a3a'
    && producer.compilerProfile?.informationalVersion === '43.12.400-servicing.26379.115+14fbf8d5271c98133561eb55185fdb05b286f578';
  const components = { declarations: 2, typeNames: 1, scopeNames: 1, termNames: 1, xmlDocumentation: 2, xmlSelection: 1, callables: 1 };
  const projectEnvironment = artifact.schemaVersion === 4 && artifact.kind === 'builtin-environment'
    && artifact.importContextVersion === 1 && artifact.importContext;
  if ((artifact.schemaVersion !== 2 && !scopedEnvironment(artifact) && !projectEnvironment) || artifact.metadataCertificateVersion !== 1 || producer?.contract !== 'fsharp-navigator.binary-facts' || producer.algorithmId !== 'binary-facts-v2'
      || !(legacy || nix)
      || Object.entries(components).some(([key,value]) => producer.componentVersions?.[key] !== value)
      || Object.keys(producer.componentVersions || {}).length !== Object.keys(components).length
      || !Array.isArray(producer.implementationHashes) || producer.implementationHashes.length !== 2
      || ['exporter','fcs'].some(role => producer.implementationHashes.filter(row => row.role === role && /^[0-9a-f]{64}$/.test(row.sha256)).length !== 1)) {
    throw new Error('Metadata helper lacks the current reviewed semantic producer contract. Build the current helper and prepare again.');
  }
  return producer;
}
function preparationDiagnostics(projects) {
  const diagnostics = [...new Set(projects.flatMap(project => project.membershipDiagnostics?.length
    ? project.membershipDiagnostics : ['Unsupported environment certificate']))];
  // A profile failure can also produce many downstream membership diagnostics.
  // Keep the actual setting/toolchain rejection visible in the bounded summary.
  const priority = message => /^(Unsupported startup selector:|Noncanonical.*startup)/i.test(message) ? 0
    : /globalization|environment contract|pinned dotnet host|wrapper\/executable|resolver\/property-function/i.test(message) ? 1 : 2;
  return diagnostics.sort((left, right) => priority(left) - priority(right)).slice(0, 4).join('; ');
}
function requireCompleteGraph(model) {
  if (model.completeness !== 'exact' || !Array.isArray(model.projects) || model.projects.length === 0) {
    throw new Error(`Incomplete project graph; no reusable context can be prepared. ${(model.diagnostics || []).slice(0, 8).join('; ') || 'No evaluated projects were returned.'}`);
  }
}
function representedAssemblies(model) {
  if (model.assemblyOwnershipVersion !== 1 || model.projects.some(project =>
    !Array.isArray(project.sourceAssemblyPaths) || !Array.isArray(project.workspaceAssemblyReferences)
    || !Array.isArray(project.referenceBindings) || !Array.isArray(project.references)
    || !Array.isArray(project.projectReferenceBindings))) {
    throw new Error('Project manifest lacks represented-source assembly provenance; reevaluate with the current helper.');
  }
  const owned = new Set(model.projects.flatMap(project => project.sourceAssemblyPaths));
  const projects = new Map(model.projects.map(project => [project.path, project]));
  const declared = model.projects.flatMap(project => project.sourceAssemblyPaths);
  if (owned.size !== declared.length || projects.size !== model.projects.length) throw new Error('Ambiguous represented source assembly ownership; reevaluate before exporting metadata.');
  if ([...owned].some(file => typeof file !== 'string' || !path.isAbsolute(file))
      || model.projects.some(project => project.outputPath && !project.sourceAssemblyPaths.includes(project.outputPath)
        || project.workspaceAssemblyReferences.some(file => !owned.has(file))
        || project.referenceBindings.some(binding => typeof binding.path !== 'string' || binding.isWorkspace !== owned.has(binding.path)))) {
    throw new Error('Project assembly ownership disagrees with represented source outputs; reevaluate before exporting metadata.');
  }
  for (const project of model.projects) {
    const edges = new Set(project.references);
    const rows = project.projectReferenceBindings;
    if (edges.size !== project.references.length || rows.length !== edges.size
        || new Set(rows.map(row => row.projectPath)).size !== rows.length
        || rows.some(row => !edges.has(row.projectPath) || !Array.isArray(row.assemblyPaths)
          || new Set(row.assemblyPaths).size !== row.assemblyPaths.length
          || row.assemblyPaths.some(file => !project.assemblyReferences.includes(file)))) {
      throw new Error('Project reference image provenance is missing or inconsistent; reevaluate before exporting metadata.');
    }
    for (const row of rows) {
      if (row.referenceOutputAssembly === false && row.assemblyPaths.length === 0) continue;
      if (row.referenceOutputAssembly !== true || row.assemblyPaths.length === 0) {
        throw new Error(`Unknown metadata coverage for project reference: ${row.projectPath}; compiler relevance and selected images must agree.`);
      }
      const source = projects.get(row.projectPath);
      if (row.assemblyPaths.some(file => source ? !source.sourceAssemblyPaths.includes(file) : owned.has(file))) {
        throw new Error('Project reference image ownership conflicts with its evaluated source owner; reevaluate before exporting metadata.');
      }
    }
  }
  return owned;
}
function requireEnvironmentCoverage(environment, model) {
  const selected = new Map();
  for (const binding of environment.referenceBindings || []) {
    if (selected.has(binding.path)) throw new Error('Import environment has duplicate selected image coverage.');
    selected.set(binding.path, binding);
  }
  const witnessed = new Set((environment.inputHashes || []).filter(row => /^[0-9a-f]{64}$/.test(row.sha256)).map(row => row.path));
  for (const project of model.projects) for (const binding of project.referenceBindings) {
    if (binding.isWorkspace) continue;
    const coverage = selected.get(binding.path);
    if (!coverage || coverage.isWorkspace !== false || coverage.identity !== binding.identity || !witnessed.has(binding.path)) {
      throw new Error(`Unknown selected reference metadata coverage: ${binding.path}; prepare matching declarations and byte witnesses.`);
    }
  }
}
async function writeJson(file, value) {
  await mkdir(path.dirname(file), { recursive: true });
  const temp = `${file}.${process.pid}.tmp`;
  await writeFile(temp, JSON.stringify(value, null, 2) + '\n');
  await rename(temp, file);
}
async function helperPath(override) {
  const file = override ? absolute(override) : path.join(root, 'semantic/bin/Release/net10.0/FSharpNavigator.Semantic.dll');
  try { await access(file); }
  catch (error) {
    if (override || error.code !== 'ENOENT') throw error;
    await exec('dotnet', ['build', 'semantic/FSharpNavigator.Semantic.fsproj', '-c', 'Release', '--nologo', '-p:RestoreLockedMode=true']);
  }
  return file;
}
async function request(helper, method, params, timeout, metrics, context = {}) {
  const measurement = metrics ? { method, ...context } : undefined;
  let output;
  try {
  output = await exec(process.env.FSHARP_NAVIGATOR_DOTNET || 'dotnet', [helper, '--once'], {
    capture: true, timeout, measurement, cancelOnSignal: true,
    input: JSON.stringify({ id: 1, method, params }) + '\n',
    env: { ...process.env, MSBUILDDISABLENODEREUSE: '1', DOTNET_CLI_USE_MSBUILD_SERVER: '0', DOTNET_NOLOGO: '1' },
  });
  } finally {
    if (metrics) {
      metrics.phases.push(measurement);
      await writeJson(metrics.file, { schemaVersion: 1, phases: metrics.phases, note: 'Explicit preparation only. Sampling adds overhead; brief memory peaks may be missed. CLI and editor memory excluded.' });
    }
  }
  const response = output.split('\n').filter(Boolean).map(line => JSON.parse(line)).find(item => item.id === 1);
  if (!response || response.error) throw new Error(`${method}: ${response?.error?.message || 'Missing helper response'}`);
  return response.result;
}
function selection(command) {
  const params = { root: absolute(command.workspaceRoot), configuration: command.configuration };
  if (command.solution) params.solution = absolute(command.solution);
  if (command.framework) params.targetFramework = command.framework;
  if (command.traceDirectory) params.traceDirectory = absolute(command.traceDirectory);
  return params;
}
async function exportCatalog(helper, model, selected, timeout, metrics, filename, batchSize) {
  requireCompleteGraph(model);
  const references = [...new Set(model.projects.flatMap(project => project.assemblyReferences || []))];
  const ownedPaths = representedAssemblies(model);
  const external = references.filter(file => !ownedPaths.has(path.resolve(file)));
  const availableReferences = [];
  // Dependency resolution may legitimately reach a workspace binary from an
  // exported external assembly. The helper certifies only its actual closure;
  // keep existing workspace reference paths available without exporting them.
  for (const file of references) { try { await access(file); availableReferences.push(file); } catch (error) { if (error.code !== 'ENOENT') throw error; } }
  const candidates = selected.length ? selected.map(absolute) : external;
  const assemblies = candidates.filter(file => !ownedPaths.has(path.resolve(file)));
  if (assemblies.length !== candidates.length) throw new Error('Library selection includes workspace output assemblies; exclude those assemblies.');
  await mkdir(path.dirname(filename), { recursive: true });
  const shardDirectory = await mkdtemp(path.join(path.dirname(filename), path.basename(filename) + '.shards-'));
  const shards = [];
  const hashes = new Map();
  let symbolCount = 0;
  let producer;
  try {
    for (let first = 0; first < assemblies.length; first += batchSize) {
      const outputPath = path.join(shardDirectory, `${String(shards.length).padStart(4, '0')}.json`);
      const response = await request(helper, 'metadata/export', { assemblyPaths: assemblies.slice(first, first + batchSize), referencePaths: availableReferences, outputPath }, timeout, metrics);
      if (response.completeness !== 'exact' || response.factsVersion !== 2 || response.outputPath !== outputPath) throw new Error('Helper did not confirm the streamed catalog shard.');
      const currentProducer = await requireMetadataContract(response);
      if (producer && JSON.stringify(producer) !== JSON.stringify(currentProducer)) throw new Error('Metadata producer changed between catalog batches.');
      producer = currentProducer;
      for (const input of response.inputHashes || []) {
        if (hashes.has(input.path) && hashes.get(input.path) !== input.sha256) throw new Error(`Library input changed between batches: ${input.path}`);
        hashes.set(input.path, input.sha256);
      }
      shards.push(path.relative(path.dirname(filename), outputPath));
      symbolCount += response.symbolCount;
    }
    if (!producer || hashes.size === 0) throw new Error('No complete external catalog was produced.');
    await writeJson(filename, { schemaVersion: 2, factsVersion: 2, metadataCertificateVersion: 1, producer, completeness: 'exact', scope: 'binary-declarations-only', catalogs: shards, inputHashes: [...hashes].map(([path, sha256]) => ({ path, sha256 })) });
    return { symbolCount, shardCount: shards.length };
  } catch (error) {
    await rm(shardDirectory, { recursive: true, force: true });
    throw error;
  }
}
async function exportEnvironment(helper, model, timeout, metrics, filename) {
  requireCompleteGraph(model);
  const owned = representedAssemblies(model);
  const references = [...new Set(model.projects.flatMap(project => project.assemblyReferences || []))];
  const existing = [];
  for (const file of references) {
    try { await access(file); existing.push(file); }
    catch (error) { if (error.code !== 'ENOENT' || !owned.has(path.resolve(file))) throw error; }
  }
  const environment = await request(helper, 'metadata/environment', { referencePaths: existing, workspaceAssemblyPaths: [...owned] }, timeout, metrics);
  const complete = environment.schemaVersion === 2 && environment.completeness === 'exact'
    && environment.typeNameInventory === 'all-external-type-declarations'
    && environment.scopeNameInventory === 'all-external-namespace-and-module-declarations'
    && environment.termNameInventory === 'all-external-expression-bindings';
  const scoped = environment.schemaVersion === 3 && scopedEnvironment(environment) && environment.typeNameInventory === 'known-external-type-declarations'
    && environment.scopeNameInventory === 'known-external-namespace-and-module-declarations'
    && environment.termNameInventory === 'known-external-expression-bindings';
  if (environment.factsVersion !== 2 || !(complete || scoped)) throw new Error('Helper did not certify supported selected import-environment coverage.');
  await requireMetadataContract(environment);
  requireEnvironmentCoverage(environment, model);
  await writeJson(filename, environment);
  return environment;
}
async function exportProjectContexts(helper, model, modelFile, timeout, metrics, filename, backend) {
  requireCompleteGraph(model);
  representedAssemblies(model);
  return exportProjectEnvironments({model, modelFile, timeout, filename, writeJson,
    request: (params, remaining, project) => request(helper, 'metadata/environment', params, remaining, metrics, {projectPath: project.path}),
    validateContract: async environment => {
      const exact = environment.completeness === 'exact' && environment.typeNameInventory === 'all-external-type-declarations'
        && environment.scopeNameInventory === 'all-external-namespace-and-module-declarations'
        && environment.termNameInventory === 'all-external-expression-bindings' && environment.unknownDomains === undefined;
      const partial = scopedEnvironment(environment) && environment.typeNameInventory === 'known-external-type-declarations'
        && environment.scopeNameInventory === 'known-external-namespace-and-module-declarations'
        && environment.termNameInventory === 'known-external-expression-bindings';
      if (environment.factsVersion !== 2 || !(exact || partial)) throw new Error('Unsupported project import inventory coverage.');
      await requireMetadataContract(environment);
    },
    validateCoverage: requireEnvironmentCoverage,
    prepareNative: (input, output, remaining, project) => prepareNative('environment', input, output, backend, metrics, remaining, {projectPath: project.path}),
    validateIndex: async (index, remaining) => {
      const executable = backend ? absolute(backend) : path.join(root, 'target/release/fsharp-navigator');
      const measurement = metrics ? {method: 'native/validate-environments'} : undefined;
      let text;
      try { text = await exec(executable, ['metadata', 'validate-environments', index], {capture: true, measurement, timeout: remaining, cancelOnSignal: true}); }
      finally { if (metrics) { metrics.phases.push(measurement); await writeJson(metrics.file, {schemaVersion: 1, phases: metrics.phases, note: 'Explicit project imports and native validation; sampled process trees are not memory bounds.'}); } }
      const receipt = JSON.parse(text.trim());
      if (receipt.validated !== true || receipt.contexts !== model.projects.length) throw new Error('Native engine did not validate every project import context.');
    },
  });
}
async function exportSharedExperiment(helper, model, selected, timeout, metrics, output, memoryMb) {
  const owned = representedAssemblies(model);
  const references = [...new Set(model.projects.flatMap(project => project.assemblyReferences || []))];
  const existing = [];
  for (const file of references) { try { await access(file); existing.push(file); } catch (error) { if (error.code !== 'ENOENT' || !owned.has(path.resolve(file))) throw error; } }
  const assemblies = selected.length ? selected.map(absolute) : existing.filter(file => !owned.has(path.resolve(file)));
  if (assemblies.some(file => owned.has(path.resolve(file)) || !existing.includes(file))) throw new Error('Shared-context catalog targets must be selected external references.');
  const outputDirectory = path.join(output, 'binary-generation');
  const result = await request(helper, 'metadata/prepare-experimental', { referencePaths: existing, workspaceAssemblyPaths: [...owned], assemblyPaths: assemblies, outputDirectory, maxWorkingSetMb: memoryMb, timeoutMilliseconds: timeout }, timeout + 1000, metrics);
  await requireMetadataContract(result);
  if (result.kind !== 'experimental-shared-binary-preparation' || result.completeness !== 'exact' || result.importCount !== 1 || result.sourceProjectChecks !== 0 || result.outputDirectory !== outputDirectory) throw new Error('Shared-context helper did not confirm a complete binary-only generation.');
  if (result.environmentPath !== path.join(outputDirectory, 'builtins.json') || result.catalogPath !== path.join(outputDirectory, 'libraries.json')) throw new Error('Shared-context helper returned artifacts outside its reserved generation.');
  // Check the actual artifact, including replies from an older helper which
  // incorrectly wrapped a partial environment in an exact job receipt.
  const environment = JSON.parse(await readFile(result.environmentPath, 'utf8'));
  if (environment.schemaVersion !== 2 || environment.completeness !== 'exact' || environment.unknownDomains !== undefined
      || environment.typeNameInventory !== 'all-external-type-declarations'
      || environment.scopeNameInventory !== 'all-external-namespace-and-module-declarations'
      || environment.termNameInventory !== 'all-external-expression-bindings') throw new Error('Shared preparation requires a complete inventory; partial provider coverage requires ordinary prepare --native-index.');
  await requireMetadataContract(environment);
  requireEnvironmentCoverage(environment, model);
  return { ...result, environment };
}
async function prepareNative(kind, input, output, backend, metrics, timeout = 300000, context = {}) {
  const executable = backend ? absolute(backend) : path.join(root, 'target/release/fsharp-navigator');
  try { await access(executable); } catch { throw new Error('Build the current native engine with cli/bin/run build, or supply --backend.'); }
  const measurement = metrics ? { method: `native/prepare/${kind}`, ...context } : undefined;
  let text;
  try { text = await exec(executable, ['metadata', 'prepare', kind, absolute(input), absolute(output)], { capture: true, measurement, timeout, cancelOnSignal: true }); }
  finally { if (metrics) { metrics.phases.push(measurement); await writeJson(metrics.file, { schemaVersion: 1, phases: metrics.phases, note: 'Explicit helper and native preparation; sampling adds overhead and can miss brief peaks. No query-time compiler.' }); } }
  return JSON.parse(text.trim());
}
export class MetadataPrepareCommand extends Command {
  static paths = [['metadata', 'prepare']];
  kind = Option.String();
  input = Option.String('--input', { required: true });
  output = Option.String('--output', { required: true });
  backend = Option.String('--backend');
  metrics = Option.String('--metrics');
  async execute() {
    if (!['catalog', 'environment'].includes(this.kind)) throw new Error('Expected catalog or environment.');
    const metrics = this.metrics ? { file: absolute(this.metrics), phases: [] } : undefined;
    console.log(JSON.stringify(await prepareNative(this.kind, this.input, this.output, this.backend, metrics), null, 2));
  }
}
class ProjectOptions extends Command {
  workspaceRoot = Option.String('--root', { required: true });
  solution = Option.String('--solution');
  configuration = Option.String('--configuration', 'Debug');
  framework = Option.String('--framework');
  helper = Option.String('--helper');
  timeout = Option.String('--timeout-ms', '300000');
  metrics = Option.String('--metrics');
  traceDirectory = Option.String('--trace-dir', { description: 'Retain private MSBuild dependency and runtime traces for explicit qualification.' });
  batchSize = Option.String('--library-batch-size', '1');
  async helperContext() {
    const timeout = Number(this.timeout);
    if (!Number.isSafeInteger(Number(this.batchSize)) || Number(this.batchSize) < 1 || Number(this.batchSize) > 128) throw new Error('--library-batch-size must be an integer from 1 to 128.');
    if (!Number.isSafeInteger(timeout) || timeout < 1) throw new Error('--timeout-ms must be a positive integer.');
    return { helper: await helperPath(this.helper), params: selection(this), timeout, metrics: this.metrics ? { file: absolute(this.metrics), phases: [] } : undefined };
  }
}
export class EvaluateCommand extends ProjectOptions {
  static paths = [['projects', 'evaluate']];
  output = Option.String('--output', { required: true });
  async execute() {
    const { helper, params, timeout, metrics } = await this.helperContext();
    const model = await request(helper, 'workspace/evaluate', params, timeout, metrics);
    await writeJson(absolute(this.output), model);
    requireCompleteGraph(model);
    console.log(`Evaluated ${model.projects.length} projects: ${absolute(this.output)}`);
  }
}
export class LibrariesExportCommand extends ProjectOptions {
  static paths = [['libraries', 'export']];
  output = Option.String('--output', { required: true });
  assemblies = Option.Array('--assembly', []);
  model = Option.String('--model');
  async execute() {
    const { helper, params, timeout, metrics } = await this.helperContext();
    const model = this.model ? JSON.parse(await readFile(absolute(this.model), 'utf8')) : await request(helper, 'workspace/evaluate', params, timeout, metrics);
    const catalog = await exportCatalog(helper, model, this.assemblies, timeout, metrics, absolute(this.output), Number(this.batchSize));
    console.log(`Exported ${catalog.symbolCount} declarations: ${absolute(this.output)}`);
  }
}
export class EnvironmentExportCommand extends ProjectOptions {
  static paths = [['libraries', 'environment']];
  output = Option.String('--output', { required: true });
  model = Option.String('--model');
  projectContexts = Option.Boolean('--project-contexts', false);
  nativeIndex = Option.Boolean('--native-index', false);
  backend = Option.String('--backend');
  async execute() {
    if (this.projectContexts && (!this.nativeIndex || !this.model)) throw new Error('Project contexts require --model and --native-index.');
    if (!this.projectContexts && (this.nativeIndex || this.backend)) throw new Error('--native-index and --backend require --project-contexts for environment export.');
    const { helper, params, timeout, metrics } = await this.helperContext();
    const model = this.model ? JSON.parse(await readFile(absolute(this.model), 'utf8')) : await request(helper, 'workspace/evaluate', params, timeout, metrics);
    if (this.projectContexts) {
      const result = await exportProjectContexts(helper, model, absolute(this.model), timeout, metrics, absolute(this.output), this.backend);
      console.log(JSON.stringify(result, null, 2));
      return;
    }
    const environment = await exportEnvironment(helper, model, timeout, metrics, absolute(this.output));
    console.log(`Exported ${environment.visitedEntities} external declarations (${environment.completeness}; ${environment.unknownDomains?.length || 0} unknown provider domains): ${absolute(this.output)}`);
  }
}
export class PrepareCommand extends ProjectOptions {
  static paths = [['prepare']];
  output = Option.String('--out', { required: true });
  semantic = Option.Boolean('--semantic-snapshot', false);
  assemblies = Option.Array('--assembly', []);
  nativeIndex = Option.Boolean('--native-index', false);
  backend = Option.String('--backend');
  sharedContext = Option.Boolean('--experimental-shared-context', false);
  sharedMemoryMb = Option.String('--shared-context-max-mb', '512');
  projectContexts = Option.Boolean('--project-contexts', false);
  async execute() {
    if (this.backend && !this.nativeIndex) throw new Error('--backend requires --native-index.');
    if (this.projectContexts && (!this.nativeIndex || this.sharedContext || this.semantic || this.assemblies.length)) {
      throw new Error('Project contexts require --native-index and independent metadata imports; catalog selection, shared preparation and semantic snapshots are unsupported.');
    }
    if (process.env.FN_DEVENV === '1') console.error('Nix preparation validates the pinned implementation, loader and locale witnesses. Unsupported project or reference contexts cannot generate editor settings. See nix/README.md.');
    const output = absolute(this.output);
    if (this.sharedContext && (!Number.isSafeInteger(Number(this.sharedMemoryMb)) || Number(this.sharedMemoryMb) < 32 || Number(this.sharedMemoryMb) > 4096)) throw new Error('--shared-context-max-mb must be an integer from 32 to 4096.');
    // Every mode uses a fresh generation. An ordinary JSON preparation failure
    // must not overwrite the model referenced by previously valid settings.
    await mkdir(path.dirname(output), { recursive: true });
    try { await mkdir(output); }
    catch (error) { if (error.code === 'EEXIST') throw new Error('Preparation requires a new --out directory; the existing generation was left unchanged.'); throw error; }
    const { helper, params, timeout, metrics } = await this.helperContext();
    const model = await request(helper, 'workspace/evaluate', params, timeout, metrics);
    const modelFile = path.join(output, 'projects.json');
    await writeJson(modelFile, model);
    requireCompleteGraph(model);
    const unsupported = model.projects.filter(project => project.membershipReusable !== true || project.environmentCertificate?.version !== 4 || project.environmentCertificate?.contract !== 'dotnet-msbuild-observed-v4');
    if (unsupported.length) throw new Error(`Project preparation cannot certify reusable source order: ${preparationDiagnostics(unsupported)}. No editor settings were generated. Review all diagnostics in ${modelFile} for ${unsupported.map(project => project.path).join(', ')}.`);
    if (this.projectContexts) {
      const environmentFile = path.join(output, 'project-environments.json');
      const result = await exportProjectContexts(helper, model, modelFile, timeout, metrics, environmentFile, this.backend);
      const settings = {'fsharpNavigator.mode': 'indexed', 'fsharpNavigator.evaluatedModelPath': modelFile, 'fsharpNavigator.builtinEnvironmentPath': environmentFile};
      await writeJson(path.join(output, 'settings.json'), settings);
      console.log(JSON.stringify({output, projects: result.contextCount, catalogCoverage: result.catalogCoverage,
        report: result.reportFile, settings, preparation: 'explicit one-shot project imports; indexed navigation starts no compiler'}, null, 2));
      return;
    }
    let catalogFile = path.join(output, 'libraries.json');
    let environmentFile = path.join(output, 'builtins.json');
    let catalog;
    let environment;
    if (this.sharedContext) {
      const shared = await exportSharedExperiment(helper, model, this.assemblies, timeout, metrics, output, Number(this.sharedMemoryMb));
      catalogFile = shared.catalogPath; environmentFile = shared.environmentPath;
      environment = shared.environment;
      catalog = { symbolCount: shared.catalogSymbols, shardCount: shared.catalogShards };
    } else {
      catalog = await exportCatalog(helper, model, this.assemblies, timeout, metrics, catalogFile, Number(this.batchSize));
      environment = await exportEnvironment(helper, model, timeout, metrics, environmentFile);
      if (scopedEnvironment(environment) && !this.nativeIndex) throw new Error('Scoped provider context requires --native-index; no editor settings were generated.');
    }
    const settings = { 'fsharpNavigator.mode': 'indexed', 'fsharpNavigator.evaluatedModelPath': modelFile, 'fsharpNavigator.libraryCatalogPath': catalogFile, 'fsharpNavigator.builtinEnvironmentPath': environmentFile };
    if (this.nativeIndex) {
      const preparedCatalog = path.join(output, 'libraries.fnmeta');
      const preparedEnvironment = path.join(output, 'builtins.fnmeta');
      await prepareNative('catalog', catalogFile, preparedCatalog, this.backend, metrics);
      await prepareNative('environment', environmentFile, preparedEnvironment, this.backend, metrics);
      settings['fsharpNavigator.libraryCatalogPath'] = preparedCatalog;
      settings['fsharpNavigator.builtinEnvironmentPath'] = preparedEnvironment;
    }
    if (this.semantic) {
      console.error('Explicit semantic snapshot export checks source context; it may take substantial time and memory.');
      const snapshot = await request(helper, 'semantic/export', params, timeout, metrics);
      const snapshotFile = path.join(output, 'semantic.json');
      await writeJson(snapshotFile, snapshot);
      if (snapshot.projects?.some(project => project.completeness !== 'exact' || project.membershipReusable !== true || project.environmentCertificate?.version !== 4)) throw new Error(`Semantic export contains incomplete projects; review ${snapshotFile}. No semantic setting was generated.`);
      settings['fsharpNavigator.semanticSnapshotPath'] = snapshotFile;
    }
    await writeJson(path.join(output, 'settings.json'), settings);
    console.log(JSON.stringify({ output, projects: model.projects.length, declarations: catalog.symbolCount, environmentCompleteness: environment?.completeness || 'exact', unknownProviderDomains: environment?.unknownDomains?.length || 0, settings, preparation: 'explicit one-shot helper; indexed navigation starts no compiler' }, null, 2));
  }
}
