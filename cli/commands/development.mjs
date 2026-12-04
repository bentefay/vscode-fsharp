import { Command, Option } from 'clipanion';
import { mkdir, copyFile, writeFile, readFile } from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import { createReadStream } from 'node:fs';
import { createHash } from 'node:crypto';
import { exec, npm, root } from '../lib/process.mjs';
import { testNative, testSerializerExtraction } from '../lib/native-tests.mjs';

export async function doctor() {
  for (const [program, args] of [['node',['--version']],['npm',['--version']],['cargo',['--version']],['rustc',['--version']],['safe-chain',['--version']]]) await exec(program,args);
  const dotnet = process.env.FSHARP_NAVIGATOR_DOTNET || 'dotnet';
  console.log(`.NET launch path: ${dotnet}; selected SDK and installed runtimes:`);
  await exec(dotnet, ['--version']);
  await exec(dotnet, ['--list-runtimes']);
  console.log(`Environment: ${process.env.FN_DEVENV === '1' ? 'pinned Nix/devenv' : 'task-local verified tools'}; indexed mode does not start FCS.`);
  if (process.env.FN_DEVENV === '1') console.error('Nix pins SDK 10.0.404/runtime 10.0.15. Explicit preparation requires the pinned implementation, loader and locale witnesses plus a supported project/reference graph. A version check alone does not qualify a project. See nix/README.md.');
}
export async function build() {
  await exec('cargo',['build','--release','--locked']);
  await npm('run','compile');
}
export async function buildDecompiler({ readyToRun = false, rid } = {}) {
  if (readyToRun && rid !== 'linux-x64') throw new Error('--ready-to-run requires explicit --rid linux-x64; no other R2R target is verified.');
  if (rid && !readyToRun) throw new Error('--rid is only supported with --ready-to-run.');
  const project = path.join(root, 'semantic/Decompiler/FSharpNavigator.Decompiler.csproj');
  const options = readyToRun ? ['--runtime', rid, '-p:PublishReadyToRun=true', '-p:RuntimeFrameworkVersion=10.0.15', '-p:TargetLatestRuntimePatch=false', `-p:NuGetLockFilePath=${path.join(root, 'semantic/Decompiler/packages.linux-x64.lock.json')}`] : [];
  await exec('dotnet', ['restore', project, '--locked-mode', ...options]);
  if (readyToRun) {
    const pins = JSON.parse(await readFile(path.join(root, 'semantic/Decompiler/runtime-packs.linux-x64.json'), 'utf8'));
    const packages = process.env.NUGET_PACKAGES || path.join(os.homedir(), '.nuget/packages');
    for (const pin of pins.packages) {
      const filename = path.join(packages, pin.id, pin.version, `${pin.id}.${pin.version}.nupkg`);
      const hash = createHash('sha512');
      for await (const chunk of createReadStream(filename)) hash.update(chunk);
      if (hash.digest('base64') !== pin.sha512) throw new Error(`Runtime build package checksum mismatch: ${pin.id} ${pin.version}`);
    }
  }
  const output = path.join(root, 'bin/decompiler', readyToRun ? `${rid}-r2r` : 'il');
  await exec('dotnet', ['publish', project, '-c', 'Release', '--no-restore', '--self-contained', 'false', '-p:UseAppHost=false', '-p:PublishReadyToRunShowWarnings=true', '--output', output, ...options]);
  console.log(`Optional one-shot decompiler: ${path.join(output, 'FSharpNavigator.Decompiler.dll')}`);
  console.log('This framework-dependent helper requires installed .NET 10.0.15; it is not bundled into the VSIX.');
}
export async function check() {
  await exec('python3', ['scripts/test_dependency_age.py']);
  await exec('python3', ['scripts/test_normalize_vsix.py']);
  await exec('python3', ['evaluation/test_engine_corpus_gate.py']);
  await exec('python3', ['extension/test/e2e/test_prepare_context.py']);
  await exec('node', ['--test', 'scripts/restore-parser-sources.test.mjs', 'scripts/package-output.test.mjs', 'scripts/isolated-install.test.mjs', 'scripts/prepare-context.test.mjs', 'scripts/native-tests.test.mjs', 'extension/test/e2e/manifest.test.cjs', 'extension/test/editorLaunch.test.cjs']);
  await exec('node',['node_modules/typescript/bin/tsc','-p','extension/tsconfig.json','--noEmit']);
  await exec('cargo',['fmt','--all','--','--check']);
  await testNative();
  await npm('run','compile');
  await exec('node',['--test','extension/test/transport.test.cjs','extension/test/transportTrace.test.cjs','extension/test/virtualDocuments.test.cjs','extension/test/adapterContract.test.cjs']);
}
export async function testHost(packaged = false) {
  const env = { ...process.env, FSHARP_BACKEND_PATH: path.join(root,'target/release/fsharp-navigator') };
  if (packaged) {
    const { buildPackage } = await import('../lib/package.mjs');
    env.FSHARP_TEST_VSIX = await buildPackage();
  }
  const command = process.platform === 'linux' ? 'extension/test/with-display.sh' : 'node';
  const args = process.platform === 'linux' ? ['node','extension/test/runTest.cjs'] : ['extension/test/runTest.cjs'];
  await exec(command,args,{env,timeout:600000});
}
export class SetupCommand extends Command {
  static paths = [['setup']];
  async execute() { await npm('ci','--ignore-scripts'); await auditDependencies(); await exec('cargo',['fetch','--locked']); await doctor(); }
}
export class DoctorCommand extends Command { static paths=[['doctor']]; async execute(){await doctor();} }
export class CheckCommand extends Command { static paths=[['check']]; async execute(){await check();} }
export class FormatCommand extends Command { static paths=[['format']]; async execute(){await exec('cargo',['fmt','--all']);} }
export class RuntimeCommand extends Command {
  static paths = [['runtime', 'fetch']];
  version = Option.String('--version', '1.145.3');
  async execute() { await exec('python3', ['scripts/fetch-editor.py', '--version', this.version]); }
}
export class BuildCommand extends Command {
  static paths=[['build']];
  semantic=Option.Boolean('--semantic',false);
  decompiler=Option.Boolean('--decompiler',false);
  readyToRun=Option.Boolean('--ready-to-run',false);
  rid=Option.String('--rid');
  async execute(){
    if ((this.readyToRun || this.rid) && !this.decompiler) throw new Error('--ready-to-run/--rid require --decompiler.');
    if (this.readyToRun && this.rid !== 'linux-x64') throw new Error('--ready-to-run requires explicit --rid linux-x64.');
    if (this.rid && !this.readyToRun) throw new Error('--rid requires --ready-to-run.');
    await build();
    if(this.semantic) await exec('dotnet',['build','semantic/FSharpNavigator.Semantic.fsproj','-c','Release','--nologo','-p:RestoreLockedMode=true']);
    if(this.decompiler) await buildDecompiler({readyToRun:this.readyToRun,rid:this.rid});
  }
}
export class TestCommand extends Command {
  static paths=[['test']];
  layer=Option.String();
  async execute(){
    if (this.layer === 'dependency-documents') { await exec('cargo', ['test', '--workspace', '--locked', 'unprepared_external_type']); return; }
    if(this.layer==='prepared-editor-harness') { await exec('python3', ['extension/test/e2e/test_prepare_context.py']); return; }
    if(this.layer==='adapter-contract') { await npm('run','compile'); await exec('node',['--test','extension/test/adapterContract.test.cjs']); return; }
    if(this.layer==='installer') { await exec('node',['--test','scripts/isolated-install.test.mjs']); return; }
    if(this.layer==='preparation') { await exec('node',['--test','scripts/prepare-context.test.mjs']); return; }
    if(this.layer==='nix-profile') {
      if (!process.env.FSHARP_CONTEXT_OUTPUT) throw new Error('FSHARP_CONTEXT_OUTPUT is required for isolated Nix profile controls.');
      await exec('python3', ['scripts/dependency-age.py', '--cached']);
      await exec('python3', ['semantic/tests/nix_profile.py'], { timeout: 300000 });
      return;
    }
    if(this.layer==='metadata-profile') {
      await exec('python3', ['scripts/dependency-age.py', '--cached']);
      await mkdir(path.join(root, 'test-results/recovery'), { recursive: true });
      for (const name of ['metadata_types', 'metadata_provenance', 'xml_selection', 'callable_facts']) {
        await exec('python3', [`semantic/tests/${name}.py`], { timeout: 180000 });
      }
      return;
    }
    if(this.layer==='nix-elf') {
      await exec(process.env.FSHARP_NAVIGATOR_DOTNET || 'dotnet', ['fsi', '--exec',
        'semantic/tests/nix_elf.fsx', path.join(root, 'semantic/bin/Release/net10.0/FSharpNavigator.Semantic.dll')]);
      return;
    }
    if(this.layer==='context-validation') {
      for (const key of ['FSHARP_CONTEXT_ROOT', 'FSHARP_CONTEXT_MODEL']) if (!process.env[key]) throw new Error(`${key} is required for the actual context validation gate.`);
      // Cargo's test launcher injects LD_LIBRARY_PATH. Run its compiled test
      // executable directly in the same pinned environment as preparation;
      // never relax the live loader-selector certificate to accommodate Cargo.
      const built = await exec('cargo', ['test', '-p', 'navigator-core', '--locked', '--no-run', '--message-format=json'], { capture: true });
      const executable = built.split('\n').filter(line => line.startsWith('{')).map(line => JSON.parse(line))
        .find(row => row.reason === 'compiler-artifact' && row.profile?.test && row.target?.name === 'navigator_core' && row.executable)?.executable;
      if (!executable) throw new Error('Cargo did not produce the native context test executable.');
      await exec(executable, ['project::preparation::tests::actual_context_job_revalidates_inside_foreground_budget', '--ignored', '--nocapture']);
      return;
    }
    if(this.layer==='consumer-membership') {
      if (!process.env.FSHARP_CONTEXT_OUTPUT) throw new Error('FSHARP_CONTEXT_OUTPUT is required for disposable consumer membership controls.');
      await exec('python3', ['scripts/dependency-age.py', '--cached']);
      await exec('python3', ['semantic/tests/consumer_membership.py'], { timeout: 300000 });
      return;
    }
    if(this.layer==='foreign-project-coverage') {
      for (const key of ['FSHARP_CONTEXT_OUTPUT', 'FSHARP_CONTEXT_MODEL', 'FSHARP_CONTEXT_ENVIRONMENT']) if (!process.env[key]) throw new Error(`${key} is required for the authored foreign-project coverage oracle.`);
      await exec('python3', ['semantic/tests/foreign_project_coverage.py'], { timeout: 300000 });
      return;
    }
    if(this.layer==='foreign-project-staleness') {
      for (const key of ['FSHARP_CONTEXT_OUTPUT', 'FSHARP_CONTEXT_MODEL', 'FSHARP_CONTEXT_HELPER']) if (!process.env[key]) throw new Error(`${key} is required for the copied foreign-binary native controls.`);
      const { foreignProjectStaleness } = await import('../lib/foreign-project-controls.mjs');
      await foreignProjectStaleness();
      return;
    }
    if(this.layer==='foreign-image-fixture') {
      for (const key of ['FSHARP_CONTEXT_OUTPUT', 'FSHARP_CONTEXT_SEED']) if (!process.env[key]) throw new Error(`${key} is required for authored private metadata images.`);
      const dotnet = process.env.FSHARP_NAVIGATOR_DOTNET || 'dotnet';
      const toolchain = await exec(dotnet, ['--info'], { capture: true });
      const measurement = {method: 'private-metadata-fixture'};
      await exec(dotnet, ['fsi', '--exec', 'semantic/tests/foreign_image_fixture.fsx'], {timeout: 60000, measurement});
      await writeFile(path.join(process.env.FSHARP_CONTEXT_OUTPUT, 'process-evidence.json'), JSON.stringify({toolchain, measurement}, null, 2)+'\n');
      return;
    }
    if(this.layer==='foreign-image-imports') {
      for (const key of ['FSHARP_CONTEXT_OUTPUT', 'FSHARP_CONTEXT_FIXTURE', 'FSHARP_CONTEXT_HELPER']) if (!process.env[key]) throw new Error(`${key} is required for the authored divergent-consumer import controls.`);
      const { foreignImageImports } = await import('../lib/foreign-image-imports.mjs');
      await foreignImageImports();
      return;
    }
    if(this.layer==='project-import-feasibility') {
      for (const key of ['FSHARP_CONTEXT_OUTPUT', 'FSHARP_CONTEXT_MODEL', 'FSHARP_CONTEXT_HELPER']) if (!process.env[key]) throw new Error(`${key} is required for separate actual import feasibility.`);
      const { projectImportFeasibility } = await import('../lib/project-import-feasibility.mjs');
      await projectImportFeasibility();
      return;
    }
    if(this.layer==='project-import-headers') {
      for (const key of ['FSHARP_CONTEXT_OUTPUT', 'FSHARP_CONTEXT_FIXTURE', 'FSHARP_CONTEXT_HELPER']) if (!process.env[key]) throw new Error(`${key} is required for authored project import headers.`);
      const { projectImportHeaders } = await import('../lib/project-import-headers.mjs');
      await projectImportHeaders();
      return;
    }
    if(this.layer==='project-reference-relevance') {
      for (const key of ['FSHARP_CONTEXT_OUTPUT', 'FSHARP_CONTEXT_FIXTURE', 'FSHARP_CONTEXT_HELPER']) if (!process.env[key]) throw new Error(`${key} is required for evaluated project-reference relevance controls.`);
      await exec('python3', ['semantic/tests/project_reference_relevance.py'], {timeout: 300000});
      return;
    }
    if(this.layer==='test-project-membership') {
      if (!process.env.FSHARP_CONTEXT_OUTPUT) throw new Error('FSHARP_CONTEXT_OUTPUT is required for disposable test-project controls.');
      await exec('python3', ['scripts/dependency-age.py', '--cached']);
      await exec('python3', ['semantic/tests/test_project_membership.py'], { timeout: 300000 });
      return;
    }
    if(this.layer==='test-project-staleness') {
      for (const key of ['FSHARP_CONTEXT_OUTPUT', 'FSHARP_CONTEXT_MODEL']) if (!process.env[key]) throw new Error(`${key} is required for disposable native test-project replay.`);
      await exec('python3', ['semantic/tests/test_project_membership.py', '--staleness-only'], { timeout: 300000 });
      return;
    }
    if(this.layer==='shared-coverage') {
      for (const key of ['FSHARP_CONTEXT_MODEL', 'FSHARP_CONTEXT_OUTPUT']) if (!process.env[key]) throw new Error(`${key} is required for the real shared-job coverage regression.`);
      await exec('python3', ['semantic/tests/shared_coverage.py'], { timeout: 300000 });
      return;
    }
    if(this.layer==='project-evaluation') {
      if (!process.env.FSHARP_CONTEXT_OUTPUT) throw new Error('FSHARP_CONTEXT_OUTPUT is required for the explicit disposable producer qualification.');
      await exec('python3', ['scripts/dependency-age.py', '--cached']);
      await exec('python3', ['semantic/tests/current_project_context.py'], { timeout: 180000 });
      return;
    }
    if(this.layer==='context') {
      for (const key of ['FSHARP_CONTEXT_ROOT', 'FSHARP_CONTEXT_OUTPUT']) if (!process.env[key]) throw new Error(`${key} is required for the authored project-context gate.`);
      await exec('python3', ['evaluation/context_navigation.py', '--root', process.env.FSHARP_CONTEXT_ROOT,
        '--binary', process.env.FSHARP_BACKEND_PATH || path.join(root, 'target/release/fsharp-navigator'),
        '--output', process.env.FSHARP_CONTEXT_OUTPUT,
        ...(process.env.FSHARP_CONTEXT_MANIFEST ? ['--manifest', process.env.FSHARP_CONTEXT_MANIFEST] : []),
        ...(process.env.FSHARP_CONTEXT_SETTINGS ? ['--settings', process.env.FSHARP_CONTEXT_SETTINGS] : [])], { timeout: 300000 });
      return;
    }
    if(this.layer==='corpus') {
      const inputs = [['FSHARP_CORPUS_GRACE', '--grace-root'], ['FSHARP_CORPUS_FSCHECK', '--fscheck-root'], ['FSHARP_CORPUS_COMPILER', '--compiler-root'], ['FSHARP_CORPUS_OUTPUT', '--output']];
      const missing = inputs.filter(([key]) => !process.env[key]).map(([key]) => key);
      if (missing.length) { console.error(`BLOCKED: engine corpus gate requires ${missing.join(', ')}.`); return 2; }
      try {
        await exec('python3', ['evaluation/engine_corpus_gate.py', '--binary', process.env.FSHARP_BACKEND_PATH || path.join(root, 'target/release/fsharp-navigator'), ...inputs.flatMap(([key, flag]) => [flag, process.env[key]])], { timeout: 240000 });
      } catch (error) {
        if (error.exitCode === 2) return 2;
        throw error;
      }
      return;
    }
    if(this.layer==='e2e' || this.layer==='email-editor') {
      for (const key of ['FSHARP_E2E_CODE', 'FSHARP_E2E_VSIX', 'FSHARP_E2E_OUTPUT']) if (!process.env[key]) throw new Error(`${key} is required for the immutable packaged editor gate.`);
      let manifest = process.env.FSHARP_E2E_MANIFEST || path.join(root, 'extension/test/e2e/manifest.json');
      let env = process.env;
      if(this.layer==='email-editor') {
        for (const key of ['FSHARP_E2E_SOURCE_ROOT', 'FSHARP_EMAIL_XML']) if (!process.env[key]) throw new Error(`${key} is required for the pinned unprepared Email.fs editor regression.`);
        if (process.env.FSHARP_E2E_PREPARE_CONTEXT || process.env.FSHARP_E2E_PREPARED_DESCRIPTOR) throw new Error('Email.fs regression must run without preparation.');
        manifest = path.resolve(process.env.FSHARP_E2E_OUTPUT) + '.manifest.json';
        await exec('python3', ['evaluation/cosmos_email_manifest.py', '--root', process.env.FSHARP_E2E_SOURCE_ROOT, '--xml', process.env.FSHARP_EMAIL_XML, '--output', manifest]);
        env = {...process.env, FSHARP_E2E_ALLOW_UNSAVED_SOURCE: '1'};
      }
      await exec('extension/test/with-display.sh', ['python3', 'extension/test/e2e/run.py',
        '--code', process.env.FSHARP_E2E_CODE, '--vsix', process.env.FSHARP_E2E_VSIX,
        '--manifest', manifest, '--output', process.env.FSHARP_E2E_OUTPUT,
        ...(process.env.FSHARP_E2E_PREPARE_CONTEXT ? ['--prepare-context', process.env.FSHARP_E2E_PREPARE_CONTEXT] : [])],
        { env, timeout: process.env.FSHARP_E2E_PREPARE_CONTEXT ? 780000 : 240000 });
      return;
    }
    if(this.layer==='unit') return check();
    if (this.layer === 'decompiler') { await buildDecompiler(); await exec('python3', ['semantic/Decompiler/test.py']); return; }
    if (this.layer === 'source-context') { await exec('cargo', ['test', '--workspace', '--locked', 'document_metadata_project_edges']); return; }
    if (this.layer === 'analysis-refusal') { await exec('cargo', ['test', '--workspace', '--locked', 'unavailable_context_analysis']); return; }
    if (this.layer === 'foreign-coverage') { await exec('cargo', ['test', '--workspace', '--locked', 'foreign_project_metadata_']); return; }
    if (this.layer === 'method-applicability') { await exec('cargo', ['test', '--workspace', '--locked', 'instance_method_']); return; }
    if (this.layer === 'native') { await testNative(); return; }
    if (this.layer === 'syntax-profile') {
      if (!process.env.FSHARP_SYNTAX_PROFILE) throw new Error('FSHARP_SYNTAX_PROFILE must name a private source-path manifest.');
      await exec('cargo', ['test', '-p', 'navigator-core', '--release', '--locked', 'actual_source_syntax_profile', '--', '--ignored', '--nocapture']); return;
    }
    if (this.layer === 'syntax-extraction') { await testSerializerExtraction(); return; }
    if (this.layer === 'ordered-source') { await exec('cargo', ['test', '--workspace', '--locked', 'ordered_source_', '--', '--nocapture']); return; }
    if (this.layer === 'nominal-visibility') { await exec('cargo', ['test', '--workspace', '--locked', 'nominal_', '--', '--nocapture']); return; }
    if (this.layer === 'candidate-budget') {
      for (let attempt = 0; attempt < 10; attempt++) await exec('cargo', ['test', '--workspace', '--locked', 'ready_context_limit_', '--', '--nocapture']);
      return;
    }
    if (this.layer === 'document') { await exec('cargo', ['test', '--workspace', '--locked', 'document_']); return; }
    if (this.layer === 'document-review-positive') {
      await exec('cargo', ['test', '--workspace', '--locked', 'document_attributed_export_positive_review_oracles', '--', '--ignored']); return;
    }
    if (this.layer === 'helper') { await exec('cargo', ['test', '--workspace', '--locked', 'helper::tests']); return; }
    if (this.layer === 'safety') {
      await build();
      await exec('node', ['--test', 'extension/test/nativeSafety.test.cjs'], {
        env: { ...process.env, FSHARP_BACKEND_PATH: path.join(root, 'target/release/fsharp-navigator') },
      });
      return;
    }
    if (this.layer === 'adapter') {
      await build();
      await exec('node', ['--test', 'extension/test/nativeAdapter.test.cjs',
        'extension/test/nativeCancellation.test.cjs', 'extension/test/documentNavigationNative.test.cjs', 'extension/test/localLexicalNative.test.cjs', 'extension/test/nativeSafety.test.cjs'], {
        env: { ...process.env, FSHARP_BACKEND_PATH: path.join(root, 'target/release/fsharp-navigator') },
      });
      return;
    }
    if(this.layer==='integration'){await build();return testHost(false);}
    if(this.layer==='ui'){await build();return testHost(true);}
    throw new Error('Expected unit, document, decompiler, helper, safety, installer, preparation, project-evaluation (explicit producer controls), context (authored cross-file gate), corpus (pinned real-source engine gate), e2e, adapter (mocked editor API with real Rust), integration, or ui.');
  }
}
export class VerifyCommand extends Command {
  static paths=[['verify']];
  async execute(){await doctor();await auditDependencies();await check();await build();await testHost(false);await testHost(true);}
}
export async function auditDependencies() {
  await exec('python3', ['scripts/dependency-age.py', '--audit-nuget']);
  await exec('cargo', ['audit', '--deny', 'warnings']);
  await exec('cargo', ['audit', '--file', 'evaluation/experiments/local-lexical-proof/implementation/Cargo.lock', '--deny', 'warnings']);
  await npm('audit', '--audit-level=low');
}
export class UpdateDependenciesCommand extends Command {
  static paths = [['dependencies', 'update']];
  async execute() {
    await exec('cargo', ['update']);
    await auditDependencies();
  }
}
export class AuditDependenciesCommand extends Command {
  static paths = [['dependencies', 'audit']];
  async execute() { await auditDependencies(); }
}
export class DependenciesCommand extends Command {
  static paths=[['dependencies','verify']];
  async execute(){
    const directory=path.join(root,'.cache','dependency-verification');await mkdir(directory,{recursive:true});
    await writeFile(path.join(directory,'package.json'),'{"private":true}');
    let blocked=false;
    try { await exec('npm',['install','safe-chain-test','--ignore-scripts','--cache',path.join(directory,'probe-cache')],{cwd:directory,capture:true}); }
    catch(error){if(!/malware|malicious|blocked/i.test(error.message))throw error;blocked=true;}
    if(!blocked)throw new Error('Safe Chain did not block its harmless malware fixture.');
    for(const file of ['package.json','package-lock.json','.npmrc'])await copyFile(path.join(root,file),path.join(directory,file));
    await exec('npm',['ci','--ignore-scripts','--cache',path.join(directory,'fresh-cache')],{cwd:directory});
    await exec('npm',['audit','--audit-level=low'],{cwd:directory});
    await auditDependencies();
  }
}
export class EngineCommand extends Command {
  static paths=[['engine']];
  args=Option.Proxy();
  async execute(){const binary=path.join(root,'target/release/fsharp-navigator');await exec(binary,this.args,{cwd:process.env.FN_INVOCATION_CWD||root});}
}
