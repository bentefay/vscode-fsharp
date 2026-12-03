"""Explicit test-only preparation in the finalized disposable editor environment."""
import hashlib, json, os, signal, subprocess, time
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


def prepare(spec_path, prepared, native, native_hash, env, output, report):
    spec = json.loads(spec_path.read_text())
    assert spec['schemaVersion'] == 1 and spec['kind'] in {'explicit-four-project-editor-preparation', 'explicit-project-editor-preparation'}
    assert env.get('FN_DEVENV') == '1', 'Preparation must inherit the pinned finalized FN_DEVENV environment'
    assert env['TEMP'] == env['TMP'] == env['TMPDIR'] == env['FSHARP_NAVIGATOR_TMPDIR'], 'Producer and editor must share private temporary selectors'
    assert digest(native) == native_hash == spec['nativeSha256'], 'Preparation backend must be the exact packaged native'
    cli = Path(spec['producerCli']); helper = Path(spec['helper']); assembly = Path(spec['assembly'])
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
    assert digest(assembly) == spec['assemblySha256']
    repository = Path(spec['sourceRepository']).resolve()
    assert Path(prepared['root']).resolve().is_relative_to(repository)
    validate_project_set(spec, repository)
    for name in spec['allowedGeneratedPaths']:
        relative = Path(name)
        assert not relative.is_absolute() and '..' not in relative.parts and 'obj' in relative.parts
        assert relative.suffix.lower() not in {'.dll', '.pdb', '.exe', '.so'}, 'Source compilation outputs cannot be allowlisted'
    generation = output/'prepared-generation'
    assert not generation.exists(), 'Preparation requires a new generation'
    command = [str(cli), 'prepare', '--root', prepared['root'], '--out', str(generation), '--helper', str(helper), '--assembly', str(assembly), '--native-index', '--backend', str(native), '--timeout-ms', '300000', '--metrics', str(output/'preparation-metrics.json'), '--trace-dir', str(output/'preparation-traces')]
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
    assert digest(native) == native_hash and digest(cli) == spec['producerCliSha256'] and digest(manifest) == spec['helperManifestSha256'] and digest(assembly) == spec['assemblySha256'], 'Preparation executable inputs changed'
    assert all(digest(helper.parent/name) == expected for name, expected in helper_hashes.items()), 'Frozen helper changed during preparation'
    model = json.loads((generation/'projects.json').read_text())
    projects = model['projects']
    assert model['completeness'] == 'exact' and sorted(p['path'] for p in projects) == sorted(spec['expectedProjects'])
    for project in projects:
        certificate = project['environmentCertificate']
        assert project['membershipReusable'] is True and certificate['version'] == 4 and certificate['contract'] == 'dotnet-msbuild-observed-v4'
        validate_environment_inputs(certificate['inputs'], env)
    builtins = json.loads((generation/'builtins.json').read_text())
    assert builtins['schemaVersion'] == 3 and builtins['completeness'] == 'partial' and builtins['unknownDomains']
    assert all(all(d['coverage'].get(k) == 'unknown' for k in ['namespaceExports','autoOpenExports','nestedTypes','members']) for d in builtins['unknownDomains'])
    settings = json.loads((generation/'settings.json').read_text())
    expected = {'fsharpNavigator.mode': 'indexed', 'fsharpNavigator.evaluatedModelPath': str(generation/'projects.json'), 'fsharpNavigator.libraryCatalogPath': str(generation/'libraries.fnmeta'), 'fsharpNavigator.builtinEnvironmentPath': str(generation/'builtins.fnmeta')}
    assert settings == expected, 'Unexpected preparation settings or runtime fallback'
    prepared['settings'] = {k.removeprefix('fsharpNavigator.'):v for k,v in settings.items() if k != 'fsharpNavigator.mode'}
    # Only a new descriptor receives the newly observed design-time inputs;
    # the original descriptor/certificates are never rewritten.
    for relative in stage['sourceChanges']['generated']:
        path = repository/relative
        prepared['hashes'].pop(str(path), None)
        if path.is_file(): prepared['hashes'][str(path)] = digest(path)
    for witness in model['inputHashes']:
        path = Path(witness['path'])
        if path.is_file():
            assert digest(path) == witness['sha256'], 'New model input changed before editor startup'
            prepared['hashes'][str(path)] = witness['sha256']
        elif path.is_dir():
            if str(path) not in prepared['directories']: prepared['directories'].append(str(path))
        elif str(path) not in prepared['missingPaths']: prepared['missingPaths'].append(str(path))
    for path in generation.rglob('*'):
        if path.is_file(): prepared['hashes'][str(path)] = digest(path)
    stage.update(projects=len(projects), files=sum(len(p['files']) for p in projects), environmentCoverage='partial; provider exports remain unknown', validated=True)
    (output/'prepared-descriptor-generated.json').write_text(json.dumps(prepared, indent=2)+'\n')
    (output/'preparation-stage.json').write_text(json.dumps(stage, indent=2)+'\n')
