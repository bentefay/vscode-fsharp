"""Explicit test-only preparation in the finalized disposable editor environment."""
import copy, hashlib, json, os, signal, subprocess, time
from pathlib import Path


def digest(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def snapshot(root):
    result = {'protected': {}, 'generated': {}}
    for directory, dirs, files in os.walk(root):
        dirs[:] = [d for d in dirs if d not in {'.git', 'node_modules', '.artifacts-e2e'}]
        for name in files:
            path = Path(directory)/name
            relative = path.relative_to(root)
            generated = 'obj' in relative.parts or 'bin' in relative.parts
            protected = (not generated and path.suffix.lower() in {'.fs', '.fsi', '.fsx', '.fsproj', '.csproj', '.props', '.targets', '.sln', '.slnx', '.json', '.config', '.yaml', '.yml', '.toml'}) or name in {'project.assets.json', 'global.json', 'NuGet.Config', 'nuget.config', 'packages.lock.json'}
            if protected or generated:
                value = {'link': os.readlink(path)} if path.is_symlink() else digest(path)
                if protected: result['protected'][str(relative)] = value
                if generated: result['generated'][str(relative)] = value
    return result


def check_changes(before, after, allowed):
    changes = {kind: [name for name in sorted(before[kind].keys() | after[kind].keys()) if before[kind].get(name) != after[kind].get(name)] for kind in before}
    assert not changes['protected'], 'Protected source/project/assets/config inputs changed: '+str(changes['protected'])
    assert set(changes['generated']) <= set(allowed), 'Unexpected design-time side effects: '+str(set(changes['generated'])-set(allowed))
    return changes


def process_table():
    table = {}
    for entry in Path('/proc').iterdir():
        if not entry.name.isdigit(): continue
        try:
            fields = (entry/'stat').read_text().rsplit(') ', 1)[1].split()
            table[int(entry.name)] = {'parent': int(fields[1]), 'group': int(fields[2]), 'start': fields[19], 'state': fields[0], 'rss': int(fields[21])*os.sysconf('SC_PAGE_SIZE')}
        except (OSError, ValueError, IndexError): pass
    return table


def bounded_command(command, env, log, measurement, timeout=360):
    """Own descendants even when the reviewed CLI creates separate groups."""
    started = time.monotonic(); owned = {}; child = None
    def sample():
        table = process_table()
        if child and child.pid in table and child.pid not in owned: owned[child.pid] = table[child.pid]['start']
        added = True
        while added:
            added = False
            for pid, entry in table.items():
                parent = entry['parent']
                if pid not in owned and parent in owned and table.get(parent, {}).get('start') == owned[parent]:
                    owned[pid] = entry['start']; added = True
        live = {pid: entry for pid, entry in table.items() if owned.get(pid) == entry['start'] and entry['state'] != 'Z'}
        measurement['peakProcessTreeRssBytes'] = max(measurement.get('peakProcessTreeRssBytes', 0), sum(entry['rss'] for entry in live.values()))
        return live
    def terminate(sig):
        live = sample()
        for pid, entry in live.items():
            try:
                # Only a witnessed group leader authorizes group termination.
                if entry['group'] == pid: os.killpg(pid, sig)
                else: os.kill(pid, sig)
            except ProcessLookupError: pass
    def interrupted(_signal, _frame): raise InterruptedError('Explicit preparation interrupted')
    previous = {s: signal.signal(s, interrupted) for s in (signal.SIGTERM, signal.SIGINT)}
    try:
        child = subprocess.Popen(command, env=env, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        while child.poll() is None:
            sample()
            if time.monotonic()-started > timeout:
                measurement['timedOut'] = True
                raise TimeoutError('Explicit preparation exceeded its whole-command deadline')
            time.sleep(.05)
        measurement['exitCode'] = child.returncode
        assert child.returncode == 0, 'Explicit preparation failed; see preparation.log'
    finally:
        try:
            terminate(signal.SIGTERM)
            until = time.monotonic()+2
            while sample() and time.monotonic() < until: time.sleep(.05)
            terminate(signal.SIGKILL)
            if child: child.wait(timeout=5)
            measurement.update(wallMs=(time.monotonic()-started)*1000, processesObserved=len(owned), remainingOwnedProcesses=list(sample()), scope='Explicit preparation process tree, separate from editor startup/query; sampled RSS is not a hard cap')
            assert not measurement['remainingOwnedProcesses'], 'Preparation left owned processes running'
        finally:
            for sig, handler in previous.items(): signal.signal(sig, handler)


def validate_environment_inputs(inputs, env):
    # MSBuild property lookup and the native v4 validator use ASCII-insensitive
    # names. Preserve the original environment; only this comparison is folded.
    current = {}
    for name, value in env.items():
        key = name.lower() if name.isascii() else name
        assert key not in current or current[key] == value, 'Conflicting case-insensitive environment names: '+name
        current[key] = value
    seen = set()
    for witness in inputs:
        name = witness['name']; key = name.lower()
        assert name.isascii() and key not in seen, 'Invalid or duplicate environment witness: '+name
        seen.add(key)
        actual = hashlib.sha256(current[key].encode()).hexdigest() if key in current else 'missing'
        assert actual == witness['sha256'], 'Producer/editor selector mismatch: '+name


def validate_project_set(spec, repository):
    projects = spec['expectedProjects']
    assert 1 <= len(projects) <= 8 and len(projects) == len(set(projects)), 'Expected projects must be a bounded distinct set'
    if spec['kind'] == 'explicit-four-project-editor-preparation':
        assert len(projects) == 4, 'Legacy four-project preparation must retain four expected projects'
    for name in projects:
        path = Path(name)
        assert path.is_absolute() and path.suffix == '.fsproj' and path.resolve().is_relative_to(repository), 'Expected project outside audited repository: '+name


def validate_descriptor(prepared, fixture, fresh):
    if fresh:
        assert prepared['settings'] == {} and fixture['assetPins'] == {}, 'Fresh preparation requires an unconfigured source descriptor, not old certificates'
        assert not prepared.get('environment'), 'Fresh preparation cannot restore old environment selectors'
    else:
        assert set(prepared['settings']) in ({'builtinEnvironmentPath','evaluatedModelPath'}, {'libraryCatalogPath','builtinEnvironmentPath','evaluatedModelPath'})
        assert all(value in prepared['hashes'] for value in prepared['settings'].values()), 'All configured assets must have pinned hashes'
        assert {key: prepared['hashes'][value] for key, value in prepared['settings'].items()} == fixture['assetPins'], 'Descriptor assets differ from immutable context pins'


def evaluation_root(spec, prepared):
    repository=Path(spec['sourceRepository']).resolve()
    root=Path(spec.get('evaluationRoot',prepared['root'])).resolve()
    assert root.is_dir() and root.is_relative_to(repository) and root.is_relative_to(Path(prepared['root']).resolve()), 'Evaluation root outside audited workspace'
    assert any(Path(p).parent == root for p in spec['expectedProjects']), 'Evaluation root must select an expected project owner'
    return str(root)


def validate_dirty_cases(spec, prepared, fixtures, cases):
    allowed=spec.get('allowedDirtyFiles',[])
    assert len(allowed)==len(set(allowed)) and len(allowed)<=8, 'Dirty files must be a bounded distinct set'
    root=Path(prepared['root']).resolve()
    for name in allowed:
        path=Path(name)
        assert path.is_absolute() and path.resolve().is_relative_to(root) and path.suffix=='.fs' and name in prepared['hashes'], 'Dirty source must be an explicitly pinned workspace F# file'
    for case in cases:
        if not case.get('edit'): continue
        name=case['edit']['file']; relative=Path(name)
        assert not relative.is_absolute() and '..' not in relative.parts, 'Dirty source must be workspace relative'
        path=root/relative
        fixture=next(f for f in fixtures if f['id']==case['fixture'])
        assert str(path) in allowed and name in fixture['files'], 'Prepared dirty edit was not explicitly allowed'
        assert case.get('operation','definition')=='definition' and not case.get('afterChoiceEdit'), 'Prepared dirty qualification supports ordinary unsaved definition edits only'


def validate_reference_conditions(conditions, model):
    evidence=[]
    for condition in conditions:
        source=Path(condition['sourcePath'])
        assert digest(source)==condition['sourceSha256'], 'Conditional reference source changed'
        owners=[p for p in model['projects'] if p['path']==condition['projectPath'] and p['targetFramework']==condition['targetFramework'] and p['configuration']==condition['configuration']]
        assert len(owners)==1, 'Conditional reference owner variant missing or ambiguous'
        owner=owners[0]; files=owner['files']
        assert owner['membershipReusable'] is True and str(source) in files, 'Conditional reference source is not an evaluated member'
        assert not any(Path(name).suffix.lower()=='.fsi' for name in files), 'Conditional reference signature absence is not established'
        evidence.append({'id':condition['id'],'sourcePath':str(source),'sourceSha256':condition['sourceSha256'],
            'projectPath':owner['path'],'targetFramework':owner['targetFramework'],'configuration':owner['configuration'],
            'compileIndex':files.index(str(source)),'orderedSources':files,'pairedSignatureInputs':[],'verified':True})
    return evidence


def prepared_manifest(manifest, stage):
    result=copy.deepcopy(manifest)
    for case in result['cases']:
        if case.get('awaitPreparedContext',{}).get('fromFreshPreparation'):
            assert case['awaitPreparedContext']=={'fromFreshPreparation':True}, 'Fresh readiness cannot mix stale counts'
            assert stage.get('validated') is True and 1 <= stage['projects'] <= 8 and stage['files'] > 0, 'Fresh readiness requires validated preparation'
            case['awaitPreparedContext']={'projects':stage['projects'],'files':stage['files']}
    return result


def validate_reference_cases(spec, prepared, cases):
    conditions=spec.get('referenceConditions',[])
    assert len({c['id'] for c in conditions})==len(conditions), 'Conditional reference IDs must be distinct'
    for case in cases:
        if case.get('operation')!='references': continue
        matches=[c for c in conditions if c['id']==case.get('conditionId')]
        assert len(matches)==1, 'Prepared reference case requires a fresh applicability condition'
        condition=matches[0]
        path=str(Path(prepared['root'])/case['query']['file'])
        assert path==condition['sourcePath'] and prepared['hashes'].get(path)==condition['sourceSha256'], 'Conditional reference case must match pinned source'
        assert not case.get('edit'), 'Changed reference scopes require a separately authored condition'


def validate_scoped_generation(generation, expected_projects, receipt, settings_override=None):
    """Validate schema4 scoped output before it enters the disposable profile."""
    generation=Path(generation).resolve()
    def contained(path):
        assert path.resolve().is_relative_to(generation), 'Scoped file escapes generation'
        return path
    model_path=generation/'projects.json'
    index_path=generation/'project-environments.json'
    model=json.loads(contained(model_path).read_text())
    assert 1 <= len(expected_projects) <= 8 and len(set(expected_projects)) == len(expected_projects), 'Expected projects must be a bounded distinct set'
    assert model.get('completeness')=='exact' and sorted(p['path'] for p in model.get('projects',[]))==sorted(expected_projects), 'Evaluated project set differs from the reviewed owner'
    assert all(p.get('membershipReusable') is True and p.get('environmentCertificate',{}).get('version')==4 for p in model['projects']), 'Evaluated source membership is not reusable'
    index=json.loads(contained(index_path).read_text())
    assert index.get('schemaVersion')==1 and index.get('kind')=='project-import-environments' and index.get('contextVersion')==1, 'Unsupported scoped project environment index'
    assert index['evaluatedModel']=={'path':str(model_path),'sha256':digest(model_path)}, 'Scoped index is bound to another evaluated model'
    assert len(index['contexts'])==len(expected_projects) and sorted(r['projectPath'] for r in index['contexts'])==sorted(expected_projects), 'Scoped children do not cover exact project set'
    for row in index['contexts']:
        project=next(p for p in model['projects'] if p['path']==row['projectPath'])
        assert all(row.get(k) == project.get(k) and isinstance(row.get(k), str) and row[k] for k in ['targetFramework','configuration']), 'Scoped child project variant mismatch'
        relative=Path(row['environmentPath'])
        assert not relative.is_absolute() and '..' not in relative.parts, 'Scoped child escapes generation'
        child=contained(generation/relative)
        assert child.suffix=='.fnmeta', 'Scoped child is not native prepared metadata'
        assert digest(child)==row['environmentSha256'], 'Scoped child digest mismatch'
        raw=contained(child.with_suffix('.json'))
        assert raw.is_file(), 'Scoped child source is missing'
        data=json.loads(raw.read_text()); assert data.get('schemaVersion')==4 and data.get('importContextVersion')==1, 'Scoped child source is not schema4'
        if data.get('completeness')=='partial':
            assert data.get('unknownDomains'), 'Provider domains must remain explicitly partial'
            assert all(all(domain.get('coverage',{}).get(k)=='unknown' for k in ['namespaceExports','autoOpenExports','nestedTypes','members']) for domain in data['unknownDomains']), 'Provider domain was narrowed'
        else:
            assert data.get('completeness')=='exact' and 'unknownDomains' not in data, 'Unknown provider domains cannot be labelled exact'
    assert len({r['environmentPath'] for r in index['contexts']})==len(expected_projects), 'Scoped child reused across projects'
    assert receipt=={'validated':True,'contexts':len(expected_projects)} and receipt['validated'] is True and type(receipt['contexts']) is int, 'Native validation receipt is missing or incorrect'
    settings_path=contained(generation/'settings.json'); settings=json.loads(settings_path.read_text())
    expected={'fsharpNavigator.mode':'indexed','fsharpNavigator.evaluatedModelPath':str(model_path),'fsharpNavigator.builtinEnvironmentPath':str(index_path)}
    assert settings==expected and (settings_override is None or settings_override==expected), 'Scoped preparation settings must omit the legacy catalog'
    assert not any(generation.rglob('libraries.*')), 'Scoped preparation cannot publish an uncertified catalog'
    return True

def prepare(spec_path, prepared, native, native_hash, env, output, report):
    spec = json.loads(spec_path.read_text())
    assert spec['schemaVersion'] == 1 and spec['kind'] in {'explicit-four-project-editor-preparation', 'explicit-project-editor-preparation'}
    assert env.get('FN_DEVENV') == '1', 'Preparation must inherit the pinned finalized FN_DEVENV environment'
    assert env['TEMP'] == env['TMP'] == env['TMPDIR'] == env['FSHARP_NAVIGATOR_TMPDIR'], 'Producer and editor must share private temporary selectors'
    assert digest(native) == native_hash == spec['nativeSha256'], 'Preparation backend must be the exact packaged native'
    cli = Path(spec['producerCli']); helper = Path(spec['helper'])
    assert cli.name == 'run' and cli.parent.name == 'bin' and cli.parent.parent.name == 'cli'
    assert digest(cli) == spec['producerCliSha256']
    manifest = Path(spec['helperManifest'])
    assert digest(manifest) == spec['helperManifestSha256']
    helper_hashes = json.loads(manifest.read_text())
    assert helper.name == 'FSharpNavigator.Semantic.dll' and helper.name in helper_hashes
    assert {str(p.relative_to(helper.parent)) for p in helper.parent.rglob('*') if p.is_file()} == set(helper_hashes), 'Frozen helper file inventory changed'
    for name, expected in helper_hashes.items():
        relative = Path(name)
        assert not relative.is_absolute() and '..' not in relative.parts
        assert digest(helper.parent/relative) == expected, 'Frozen helper manifest mismatch: '+name
    repository = Path(spec['sourceRepository']).resolve()
    assert Path(prepared['root']).resolve().is_relative_to(repository)
    validate_project_set(spec, repository)
    for name in spec['allowedGeneratedPaths']:
        relative = Path(name)
        assert not relative.is_absolute() and '..' not in relative.parts and 'obj' in relative.parts
        assert relative.suffix.lower() not in {'.dll', '.pdb', '.exe', '.so'}, 'Source compilation outputs cannot be allowlisted'
    generation = output/'prepared-generation'
    assert not generation.exists(), 'Preparation requires a new generation'
    selected_root = evaluation_root(spec, prepared)
    command = [str(cli), 'prepare', '--root', selected_root, '--out', str(generation), '--helper', str(helper), '--project-contexts', '--native-index', '--backend', str(native), '--timeout-ms', '300000', '--metrics', str(output/'preparation-metrics.json'), '--trace-dir', str(output/'preparation-traces')]
    stage = {'command': command, 'generation': str(generation), 'environmentHashes': {k: hashlib.sha256(v.encode()).hexdigest() for k,v in env.items()}, 'selectors': {k:env.get(k) for k in ['TEMP','TMP','TMPDIR','FSHARP_NAVIGATOR_TMPDIR','FN_DEVENV','HOME','PATH','LANG','LC_ALL']}, 'nativeSha256': native_hash, 'helperSha256': helper_hashes[helper.name]}
    report['explicitPreparation'] = stage
    before = snapshot(repository)
    (output/'source-before-preparation.json').write_text(json.dumps(before, indent=2)+'\n')
    try:
        with (output/'preparation.log').open('w') as log: bounded_command(command, env, log, stage)
    finally:
        after = snapshot(repository)
        (output/'source-after-preparation.json').write_text(json.dumps(after, indent=2)+'\n')
        try: stage['sourceChanges'] = check_changes(before, after, spec['allowedGeneratedPaths'])
        finally: (output/'preparation-stage.json').write_text(json.dumps(stage, indent=2)+'\n')
    assert digest(native) == native_hash and digest(cli) == spec['producerCliSha256'] and digest(manifest) == spec['helperManifestSha256'], 'Preparation executable inputs changed'
    assert all(digest(helper.parent/name) == expected for name, expected in helper_hashes.items()), 'Frozen helper changed during preparation'
    model = json.loads((generation/'projects.json').read_text())
    projects = model['projects']
    assert model['completeness'] == 'exact' and sorted(p['path'] for p in projects) == sorted(spec['expectedProjects'])
    for project in projects:
        certificate = project['environmentCertificate']
        assert project['membershipReusable'] is True and certificate['version'] == 4 and certificate['contract'] == 'dotnet-msbuild-observed-v4'
        validate_environment_inputs(certificate['inputs'], env)
    # Capture the exact packaged engine receipt in the same finalized environment.
    # The producer's success alone is not a native validation receipt.
    validation = {'command': [str(native), 'metadata', 'validate-environments', str(generation/'project-environments.json')]}
    stage['nativeValidation'] = validation
    receipt_path = output/'native-validation.json'
    with receipt_path.open('w') as log:
        bounded_command(validation['command'], env, log, validation, timeout=60)
    receipt = json.loads(receipt_path.read_text())
    validate_scoped_generation(generation, spec['expectedProjects'], receipt)
    validation['receipt'] = receipt
    stage['referenceConditions'] = validate_reference_conditions(spec.get('referenceConditions',[]), model)
    settings = json.loads((generation/'settings.json').read_text())
    updated = copy.deepcopy(prepared)
    updated['settings'] = {k.removeprefix('fsharpNavigator.'):v for k,v in settings.items() if k != 'fsharpNavigator.mode'}
    # Only a new descriptor receives the newly observed design-time inputs;
    # the original descriptor/certificates are never rewritten.
    for relative in stage['sourceChanges']['generated']:
        path = repository/relative
        updated['hashes'].pop(str(path), None)
        if path.is_file(): updated['hashes'][str(path)] = digest(path)
    for witness in model['inputHashes']:
        path = Path(witness['path'])
        if path.is_file():
            assert digest(path) == witness['sha256'], 'New model input changed before editor startup'
            updated['hashes'][str(path)] = witness['sha256']
        elif path.is_dir():
            if str(path) not in updated['directories']: updated['directories'].append(str(path))
        elif str(path) not in updated['missingPaths']: updated['missingPaths'].append(str(path))
    for path in generation.rglob('*'):
        assert path.resolve().is_relative_to(generation.resolve()), 'Scoped generation contains escaping link'
        if path.is_file(): updated['hashes'][str(path)] = digest(path)
    stage.update(projects=len(projects), files=sum(len(p['files']) for p in projects), environmentCoverage='partial; provider exports remain unknown', validated=True)
    (output/'prepared-descriptor-generated.json').write_text(json.dumps(updated, indent=2)+'\n')
    (output/'preparation-stage.json').write_text(json.dumps(stage, indent=2)+'\n')
    prepared.clear(); prepared.update(updated)
