import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, existsSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';
import { exportProjectEnvironments, defaultImportNames } from '../cli/lib/project-environments.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

function scopedFixture(t, mutate) {
  const f = fixture(t, {});
  const a = path.join(f.directory, 'a.dll'), b = path.join(f.directory, 'b.dll');
  writeFileSync(a, 'same identity, first exports'); writeFileSync(b, 'same identity, different exports');
  const absent = path.join(f.directory, 'Source.dll');
  const model = {projects: [a, b].map((image, i) => ({path: path.join(f.directory, `${i}.fsproj`), targetFramework: 'net10.0', configuration: 'Debug',
    compilerArgs: [`-r:${image}`, `-r:${absent}`], assemblyReferences: [image, absent], workspaceAssemblyReferences: [absent],
    referenceBindings: [{path: image, isWorkspace: false}, {path: absent, isWorkspace: true}]}))};
  writeFileSync(f.modelPath, JSON.stringify(model));
  const requests = [];
  const options = {model, modelFile: f.modelPath, filename: path.join(f.directory, 'generation/index.json'), timeout: 10000,
    writeJson: async (file, value) => writeFileSync(file, JSON.stringify(value)),
    request: async (params, timeout, project) => {
      requests.push(params); assert(timeout > 0 && timeout <= 10000);
      const value = {schemaVersion: 4, importContextVersion: 1, importContext: params.importContext, completeness: 'exact'};
      mutate?.({params, project, value, f});
      writeFileSync(params.outputPath, JSON.stringify(value));
      return {outputPath: params.outputPath};
    }, validateContract: async () => {}, validateCoverage: () => {},
    prepareNative: async (input, output) => writeFileSync(output, readFileSync(input)),
    validateIndex: async () => {},
  };
  return {...f, options, requests, absent};
}

test('scoped publication keeps distinct ordered requests and binds every child byte generation', async t => {
  const f = scopedFixture(t);
  const result = await exportProjectEnvironments(f.options);
  assert.equal(result.contextCount, 2);
  assert.equal(f.requests.length, 2, 'Separate contexts must not be merged by assembly identity');
  for (const [i, request] of f.requests.entries()) {
    assert.deepEqual(request.referencePaths, [f.options.model.projects[i].assemblyReferences[0]]);
    assert.deepEqual(request.importContext.requestedReferencePaths, f.options.model.projects[i].assemblyReferences);
    assert.deepEqual(request.importContext.sourceExcludedAssemblyPaths, [f.absent]);
    assert.deepEqual(request.importContext.requestedNames, defaultImportNames);
  }
  const index = JSON.parse(readFileSync(f.options.filename));
  for (const row of index.contexts) {
    const bytes = readFileSync(path.join(path.dirname(f.options.filename), row.environmentPath));
    assert.equal(row.environmentSha256, createHash('sha256').update(bytes).digest('hex'));
  }
  assert.match(result.catalogCoverage, /unavailable/);
});

test('scoped helper header key order does not change applicability equality', async t => {
  const f = scopedFixture(t, ({value}) => { value.importContext = {
    requestedNames: value.importContext.requestedNames,
    sourceExcludedAssemblyPaths: value.importContext.sourceExcludedAssemblyPaths,
    requestedReferencePaths: value.importContext.requestedReferencePaths}; });
  const result = await exportProjectEnvironments(f.options);
  assert.equal(result.contextCount, 2);
});

test('a mismatched child records each project failure and publishes no index', async t => {
  const f = scopedFixture(t, ({value}) => { value.importContext = {...value.importContext, requestedNames: ['Tag']}; });
  await assert.rejects(exportProjectEnvironments(f.options), /exact project import request/);
  assert.equal(f.requests.length, 2, 'Both project-specific failures must be recorded');
  assert.equal(existsSync(f.options.filename), false);
});

test('a model changed during imports cannot publish its completed children', async t => {
  const f = scopedFixture(t, ({f}) => writeFileSync(f.modelPath, '{"changed":true}'));
  await assert.rejects(exportProjectEnvironments(f.options), /Project import preparation failed/);
  assert.equal(existsSync(f.options.filename), false);
});

test('native index rejection fails scoped publication after individually prepared children', async t => {
  const f = scopedFixture(t);
  f.options.validateIndex = async () => { throw new Error('Native child applicability rejected'); };
  await assert.rejects(exportProjectEnvironments(f.options), /Native child applicability rejected/);
  assert.equal(f.requests.length, 2);
});

test('cancelled imports record remaining projects without starting another helper', async t => {
  const f = scopedFixture(t);
  let requests = 0;
  f.options.request = async () => { requests++; throw Object.assign(new Error('cancelled'), {cancelled: true}); };
  await assert.rejects(exportProjectEnvironments(f.options), /Not attempted: preparation cancelled/);
  assert.equal(requests, 1);
  assert.equal(existsSync(f.options.filename), false);
});

test('explicit preparation cancellation terminates its detached helper and descendants', {skip: process.platform !== 'linux'}, async t => {
  const f = fixture(t, {});
  const pids = path.join(f.directory, 'pids.json');
  const helper = path.join(f.directory, 'tree.cjs');
  writeFileSync(helper, `const {spawn}=require('node:child_process');const fs=require('node:fs');const child=spawn(process.execPath,['-e','process.on("SIGTERM",()=>{});setInterval(()=>{},1000)'],{stdio:'ignore'});fs.writeFileSync(${JSON.stringify(pids)},JSON.stringify([process.pid,child.pid]));setInterval(()=>{},1000);`);
  const runner = path.join(f.directory, 'runner.mjs');
  writeFileSync(runner, `import {exec} from ${JSON.stringify(pathToFileURL(path.join(root, 'cli/lib/process.mjs')).href)};try{await exec(process.execPath,[${JSON.stringify(helper)}],{capture:true,timeout:10000,cancelOnSignal:true});process.exitCode=2;}catch(error){console.log(JSON.stringify({cancelled:error.cancelled}));}`);
  const child = spawn(process.execPath, [runner], {stdio: ['ignore', 'pipe', 'pipe']});
  let output = '', errors = '';
  child.stdout.on('data', value => { output += value; }); child.stderr.on('data', value => { errors += value; });
  const closed = new Promise((resolve, reject) => { child.on('error', reject); child.on('close', code => resolve(code)); });
  t.after(() => child.kill('SIGKILL'));
  const deadline = Date.now() + 5000;
  while (!existsSync(pids) && Date.now() < deadline) await new Promise(resolve => setTimeout(resolve, 20));
  assert(existsSync(pids), 'Owned process tree did not start');
  const owned = JSON.parse(readFileSync(pids));
  t.after(() => { for (const pid of owned) try { process.kill(pid, 'SIGKILL'); } catch {} });
  child.kill('SIGINT');
  assert.equal(await closed, 0, errors);
  assert.equal(JSON.parse(output).cancelled, true);
  for (const pid of owned) {
    let state;
    try { state = readFileSync(`/proc/${pid}/stat`, 'utf8').split(') ')[1].split(' ')[0]; } catch (error) { if (error.code !== 'ENOENT') throw error; }
    assert(!state || state === 'Z', `Owned process ${pid} survived cancellation (${state})`);
  }
});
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
function fixtureProducer() {
  return { contract: 'fsharp-navigator.binary-facts', algorithmId: 'binary-facts-v2',
    runtime: '.NET 10.0.11', compilerProfile: {
      assemblyIdentity: 'FSharp.Compiler.Service, Version=43.12.400.0, Culture=neutral, PublicKeyToken=b03f5f7f11d50a3a',
      informationalVersion: '43.12.400-servicing.26379.115+14fbf8d5271c98133561eb55185fdb05b286f578' },
    componentVersions: { declarations: 2, typeNames: 1, scopeNames: 1, termNames: 1, xmlDocumentation: 2, xmlSelection: 1, callables: 1 },
    implementationHashes: [{ role: 'exporter', sha256: '0'.repeat(64) }, { role: 'fcs', sha256: '1'.repeat(64) }] };
}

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
  const model = { assemblyOwnershipVersion: 1, completeness: 'exact', projects: [{ path: path.join(f.directory, 'P.fsproj'), membershipReusable: true,
    environmentCertificate: { version: 4, contract: 'dotnet-msbuild-observed-v4' },
    assemblyReferences: [library], workspaceAssemblyReferences: [], sourceAssemblyPaths: [], references: [], projectReferenceBindings: [], referenceBindings: [{path: library, isWorkspace: false}] }] };
  const producer = fixtureProducer();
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

test('legacy project ownership cannot silently exclude foreign metadata', t => {
  const f = fixture(t, { completeness: 'exact', projects: [{ path: '/fixture/P.fsproj',
    assemblyReferences: ['/fixture/C.dll'], workspaceAssemblyReferences: ['/fixture/C.dll'],
    referenceBindings: [{path: '/fixture/C.dll', isWorkspace: true}] }] });
  for (const phase of ['environment', 'export']) {
    const result = f.run('libraries', phase, '--root', f.directory, '--model', f.modelPath, '--output', path.join(f.directory, phase+'.json'));
    assert.notEqual(result.status, 0);
    assert.match(result.stdout + result.stderr, /represented-source assembly provenance/i);
    assert.equal(existsSync(f.calls), false);
  }
});

test('foreign DLL ownership must agree with represented source outputs', t => {
  const f = fixture(t, { assemblyOwnershipVersion: 1, completeness: 'exact', projects: [{path: '/fixture/P.fsproj',
    references: [], projectReferenceBindings: [],
    outputPath: '/fixture/P.dll', sourceAssemblyPaths: ['/fixture/P.dll'],
    assemblyReferences: ['/fixture/C.dll'], workspaceAssemblyReferences: ['/fixture/P.dll', '/fixture/C.dll'],
    referenceBindings: [{path: '/fixture/C.dll', isWorkspace: true}] }] });
  const result = f.run('libraries', 'environment', '--root', f.directory, '--model', f.modelPath, '--output', path.join(f.directory, 'environment.json'));
  assert.notEqual(result.status, 0);
  assert.match(result.stdout + result.stderr, /ownership disagrees/i);
  assert.equal(existsSync(f.calls), false);
});

test('a missing foreign DLL prevents an apparently complete environment', t => {
  const f = fixture(t, { assemblyOwnershipVersion: 1, completeness: 'exact', projects: [{path: '/fixture/P.fsproj',
    references: [], projectReferenceBindings: [],
    outputPath: '/fixture/P.dll', sourceAssemblyPaths: ['/fixture/P.dll'],
    assemblyReferences: ['/fixture/missing-foreign.dll'], workspaceAssemblyReferences: ['/fixture/P.dll'],
    referenceBindings: [{path: '/fixture/missing-foreign.dll', isWorkspace: false, exists: false}] }] });
  const result = f.run('libraries', 'environment', '--root', f.directory, '--model', f.modelPath, '--output', path.join(f.directory, 'environment.json'));
  assert.notEqual(result.status, 0);
  assert.match(result.stdout + result.stderr, /ENOENT/);
  assert.equal(existsSync(f.calls), false);
  assert.equal(existsSync(path.join(f.directory, 'environment.json')), false);
});

test('foreign binaries reach catalog and environment requests without source exclusion', t => {
  const f = fixture(t, {});
  const foreign = path.join(f.directory, 'C.dll');
  writeFileSync(foreign, 'selection fixture, not metadata');
  const source = path.join(f.directory, 'P.dll');
  const model = { assemblyOwnershipVersion: 1, completeness: 'exact', projects: [{path: path.join(f.directory, 'P.fsproj'),
    references: [path.join(f.directory, 'C.csproj')], projectReferenceBindings: [{projectPath: path.join(f.directory, 'C.csproj'), assemblyPaths: [foreign], referenceOutputAssembly: true}],
    outputPath: source, sourceAssemblyPaths: [source], workspaceAssemblyReferences: [source],
    assemblyReferences: [foreign], referenceBindings: [{path: foreign, isWorkspace: false, exists: true}] }] };
  writeFileSync(f.modelPath, JSON.stringify(model));
  const captured = path.join(f.directory, 'request.json');
  writeFileSync(f.helper, `const fs=require('node:fs');let text='';process.stdin.on('data',c=>text+=c);process.stdin.on('end',()=>{fs.writeFileSync(${JSON.stringify(captured)},text);process.stdout.write(JSON.stringify({id:1,result:{}})+'\\n');});`);
  for (const phase of ['environment', 'export']) {
    const result = f.run('libraries', phase, '--root', f.directory, '--model', f.modelPath, '--output', path.join(f.directory, phase+'.json'));
    assert.notEqual(result.status, 0, 'The deliberately empty helper response cannot certify metadata');
    const request = JSON.parse(readFileSync(captured, 'utf8'));
    assert.equal(request.method, 'metadata/'+phase);
    assert.deepEqual(request.params.referencePaths, [foreign]);
    if (phase === 'environment') assert.deepEqual(request.params.workspaceAssemblyPaths, [source]);
    else assert.deepEqual(request.params.assemblyPaths, [foreign]);
  }
});

test('edge omission, spoofing, duplicate ownership and absent images cannot certify foreign coverage', t => {
  const base = { assemblyOwnershipVersion: 1, completeness: 'exact', projects: [{path: '/fixture/P.fsproj',
    outputPath: '/fixture/P.dll', sourceAssemblyPaths: ['/fixture/P.dll'], workspaceAssemblyReferences: ['/fixture/P.dll'],
    references: ['/fixture/C.csproj'], projectReferenceBindings: [{projectPath: '/fixture/C.csproj', assemblyPaths: ['/fixture/C.dll'], referenceOutputAssembly: true}],
    assemblyReferences: ['/fixture/C.dll'], referenceBindings: [{path: '/fixture/C.dll', isWorkspace: false, exists: true}] }] };
  const cases = [
    ['omitted-field', model => { delete model.projects[0].projectReferenceBindings; }, /represented-source assembly provenance/],
    ['omitted-edge', model => { model.projects[0].projectReferenceBindings = []; }, /image provenance/],
    ['empty-foreign-edge', model => { model.projects[0].projectReferenceBindings[0].assemblyPaths = []; }, /Unknown metadata coverage/],
    ['missing-relevance', model => { delete model.projects[0].projectReferenceBindings[0].referenceOutputAssembly; }, /Unknown metadata coverage/],
    ['unknown-relevance', model => { model.projects[0].projectReferenceBindings[0].referenceOutputAssembly = null; }, /Unknown metadata coverage/],
    ['false-with-selected-image', model => { model.projects[0].projectReferenceBindings[0].referenceOutputAssembly = false; }, /Unknown metadata coverage/],
    ['unselected-image', model => { model.projects[0].projectReferenceBindings[0].assemblyPaths = ['/fixture/Other.dll']; }, /image provenance/],
    ['wrong-project', model => { model.projects[0].projectReferenceBindings[0].projectPath = '/fixture/Other.csproj'; }, /image provenance/],
    ['duplicate-edge', model => { model.projects[0].projectReferenceBindings.push(model.projects[0].projectReferenceBindings[0]); }, /image provenance/],
    ['foreign-image-claimed-as-source', model => {
      model.projects[0].sourceAssemblyPaths.push('/fixture/C.dll');
      model.projects[0].workspaceAssemblyReferences.push('/fixture/C.dll');
      model.projects[0].referenceBindings[0].isWorkspace = true;
    }, /ownership conflicts/],
    ['duplicate-source-owner', model => {
      model.projects.push({...structuredClone(model.projects[0]), path: '/fixture/Q.fsproj'});
    }, /Ambiguous represented source/],
  ];
  for (const [name, mutate, diagnostic] of cases) {
    const model = structuredClone(base);
    mutate(model);
    const f = fixture(t, model);
    const result = f.run('libraries', 'environment', '--root', f.directory, '--model', f.modelPath, '--output', path.join(f.directory, name+'.json'));
    assert.notEqual(result.status, 0, name);
    assert.match(result.stdout + result.stderr, diagnostic, name);
    assert.equal(existsSync(f.calls), false, name+' must stop before metadata loading');
  }
});

test('an evaluated build-only project reference is excluded before metadata loading', t => {
  const f = fixture(t, {assemblyOwnershipVersion: 1, completeness: 'exact', projects: [{path: '/fixture/P.fsproj',
    outputPath: '/fixture/P.dll', sourceAssemblyPaths: ['/fixture/P.dll'], workspaceAssemblyReferences: ['/fixture/P.dll'],
    references: ['/fixture/C.csproj'], projectReferenceBindings: [{projectPath: '/fixture/C.csproj', assemblyPaths: [], referenceOutputAssembly: false}],
    assemblyReferences: [], referenceBindings: []}]});
  const result = f.run('libraries', 'environment', '--root', f.directory, '--model', f.modelPath, '--output', path.join(f.directory, 'environment.json'));
  assert.notEqual(result.status, 0, 'The deliberately empty helper response cannot certify metadata');
  assert.doesNotMatch(result.stdout + result.stderr, /Unknown metadata coverage|image provenance/);
  assert.equal(existsSync(f.calls), true, 'Build-only edge must not require an imported image');
});

test('positive metadata rows do not substitute for every selected image witness', t => {
  const f = fixture(t, {});
  const foreign = path.join(f.directory, 'C.dll');
  writeFileSync(foreign, 'selection fixture, not metadata');
  const source = path.join(f.directory, 'P.dll');
  const identity = 'C, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null';
  const model = {assemblyOwnershipVersion: 1, completeness: 'exact', projects: [{path: path.join(f.directory, 'P.fsproj'),
    outputPath: source, sourceAssemblyPaths: [source], workspaceAssemblyReferences: [source],
    references: [], projectReferenceBindings: [], assemblyReferences: [foreign],
    referenceBindings: [{path: foreign, identity, isWorkspace: false, exists: true}]}]};
  writeFileSync(f.modelPath, JSON.stringify(model));
  const base = {schemaVersion: 2, factsVersion: 2, metadataCertificateVersion: 1, kind: 'builtin-environment',
    producer: fixtureProducer(), completeness: 'exact', typeNameInventory: 'all-external-type-declarations',
    scopeNameInventory: 'all-external-namespace-and-module-declarations', termNameInventory: 'all-external-expression-bindings',
    referenceBindings: [{path: foreign, identity, isWorkspace: false}], inputHashes: [{path: foreign, sha256: 'a'.repeat(64)}],
    typeNames: {Tag: [{identity: {assemblyPath: foreign, fullName: 'Foreign.Tag'}}]}, visitedEntities: 1};
  const cases = [
    ['missing-image', value => { value.referenceBindings = []; }],
    ['wrong-image-identity', value => { value.referenceBindings[0].identity = 'Another, Version=1.0.0.0'; }],
    ['source-excluded-image', value => { value.referenceBindings[0].isWorkspace = true; }],
    ['missing-byte-witness', value => { value.inputHashes = []; }],
    ['duplicate-selected-image', value => { value.referenceBindings.push(value.referenceBindings[0]); }],
  ];
  for (const [name, mutate] of cases) {
    const value = structuredClone(base); mutate(value);
    writeFileSync(f.helper, `let text='';process.stdin.on('data',c=>text+=c);process.stdin.on('end',()=>process.stdout.write(JSON.stringify({id:1,result:${JSON.stringify(value)}})+'\\n'));`);
    const output = path.join(f.directory, name+'.json');
    const result = f.run('libraries', 'environment', '--root', f.directory, '--model', f.modelPath, '--output', output);
    assert.notEqual(result.status, 0, name);
    assert.match(result.stdout + result.stderr, /selected (?:reference metadata|image) coverage/i, name);
    assert.equal(existsSync(output), false, name);
  }
});
