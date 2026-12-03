#!/usr/bin/env python3
"""Real pinned Nix producer/native replay controls in a disposable offline project.

Filesystem mutations of Nix inputs exist only in a read-only bubblewrap mount
namespace. This does not mutate the shared store or any Cosmos input.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'evaluation'))
from run import Session


def main():
    output = Path(os.environ['FSHARP_CONTEXT_OUTPUT']).resolve()
    output.mkdir(parents=True, exist_ok=False)
    fixture = output / 'fixture'
    fixture.mkdir()
    profile = json.loads((ROOT/'semantic/profiles/nix-sdk404-linux-x64.json').read_text())
    binary = ROOT/'target/release/fsharp-navigator'
    helper = ROOT/'semantic/bin/Release/net10.0/FSharpNavigator.Semantic.dll'
    sha = lambda p: hashlib.sha256(Path(p).read_bytes()).hexdigest()
    report = {'kind': 'pinned-nix-profile-controls', 'rows': [], 'failures': [],
              'helperSha256': sha(helper), 'nativeSha256': sha(binary),
              'scope': 'Disposable offline project and isolated mount mutations; no Cosmos/editor or provider support claim'}
    project = fixture/'P.fsproj'
    project.write_text('''<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup>
<TargetFramework>net10.0</TargetFramework><DisableImplicitFSharpCoreReference>true</DisableImplicitFSharpCoreReference>
<RestorePackagesWithLockFile>true</RestorePackagesWithLockFile><NuGetAudit>false</NuGetAudit>
</PropertyGroup><ItemGroup><Compile Include="A.fsi"/><Compile Include="A.fs"/><Compile Include="B.fs"/>
<Reference Include="FSharp.Core"><HintPath>$(MSBuildToolsPath)/FSharp/FSharp.Core.dll</HintPath></Reference>
</ItemGroup></Project>''')
    (fixture/'global.json').write_text(json.dumps({'sdk': {'version': profile['sdkVersion'], 'rollForward': 'disable'}}))
    (fixture/'NuGet.Config').write_text('<configuration><packageSources><clear /></packageSources></configuration>')
    (fixture/'packages.lock.json').write_text('{"version":1,"dependencies":{"net10.0":{}}}')
    (fixture/'A.fsi').write_text('module Types\ntype Identifier = Identifier of int\n')
    (fixture/'A.fs').write_text('module Types\ntype Identifier = Identifier of int\n')
    (fixture/'B.fs').write_text('module Consumer\nlet identity (value: Types.Identifier) = value\n')
    dotnet = os.environ.get('FSHARP_NAVIGATOR_DOTNET', 'dotnet')
    def command(args, label, timeout=120):
        result = subprocess.run([str(x) for x in args], text=True, capture_output=True, timeout=timeout)
        (output/(label+'.log')).write_text(result.stdout+result.stderr)
        assert result.returncode == 0, (label, result.stdout[-1000:], result.stderr[-1000:])
        return result
    command([dotnet, 'restore', project, '--locked-mode', '--nologo', '-v:q'], 'offline-restore')
    def evaluate(label):
        dest = output/(label+'.json')
        command([ROOT/'cli/bin/run', 'projects', 'evaluate', '--root', fixture, '--output', dest,
                 '--timeout-ms', '30000', '--metrics', output/(label+'-metrics.json')], label)
        model = json.loads(dest.read_text())
        return dest, model
    model_path, model = evaluate('baseline')
    assert model['projects'][0]['membershipReusable'], model['projects'][0]['membershipDiagnostics']
    def native(label, mounts=None, env=None, expect=True):
        launch = [str(binary), 'daemon']
        if mounts or env:
            launch = ['bwrap', '--ro-bind', '/', '/', '--bind', str(output), str(output),
                      *[arg for source, target in (mounts or []) for arg in ['--ro-bind', str(source), str(target)]],
                      *[arg for key, value in (env or {}).items() for arg in ['--setenv', key, value]], '--', *launch]
        session = Session(launch, timeout=60, memory_limit_mib=0, sample_interval=.05)
        try:
            opened, cost = session.call('workspace/open', {'root': str(fixture), 'mode': 'indexed',
                'evaluatedModelPath': str(model_path), 'cacheDir': str(output/'native-cache')})
            assert 'error' not in opened, opened
            result, cost = session.call('workspace/index', {})
            if expect:
                assert 'error' not in result, result
                tree, _ = session.call('workspace/tree', {})
                assert tree.get('result', {}).get('completeness') == 'exact', tree
            else:
                assert 'error' in result, result
            stats, _ = session.call('workspace/stats', {})
            assert stats['result']['helperStarts'] == stats['result']['compilerLaunches'] == 0, stats
            report['rows'].append({'case': label, 'passed': True, 'expectedAcceptance': expect,
                                   'response': result, 'cost': cost, 'stats': stats})
            return result
        finally:
            session.close()
    try:
        native('fresh accepted')
        native('restart accepted')
        for label, env in [('culture changed', {'LANG':'tr_TR.UTF-8','LC_ALL':'tr_TR.UTF-8'}),
                           ('versioned locale override', {'LOCALE_ARCHIVE_2_27':profile['localeArchive']}),
                           ('noncanonical versioned locale', {'locale_archive_2_27':profile['localeArchive']}),
                           ('loader override', {'LD_LIBRARY_PATH':str(output)})]:
            native(label, env=env, expect=False)
        for name in ['P.fsproj', 'global.json', 'obj/project.assets.json']:
            path = fixture/name
            original = path.read_bytes()
            try:
                path.write_bytes(original+b'\n ')
                native('stale '+name, expect=False)
            finally:
                path.write_bytes(original)
            native('restored '+name)
        signature = fixture/'A.fsi'
        original = signature.read_bytes()
        try:
            signature.write_bytes(original.replace(b'Identifier', b'NewIdentifier'))
            refreshed = native('signature edit reindexes source')
            assert refreshed['result']['reindexedFiles'] >= 1, refreshed
        finally:
            signature.write_bytes(original)
        native('signature restored and reindexed')
        archive = output/'changed-archive'
        shutil.copyfile(profile['localeArchive'], archive)
        with archive.open('r+b') as stream:
            stream.seek(-1, 2)
            byte = stream.read(1)
            stream.seek(-1, 2)
            stream.write(bytes([byte[0]^1]))
        native('locale archive bytes', mounts=[(archive, profile['localeArchive'])], expect=False)
        archive.unlink()
        cache_dir = output/'changed-loader-etc'
        cache_dir.mkdir()
        (cache_dir/'ld.so.cache').write_bytes(b'not the witnessed absent cache')
        native('absent loader cache becomes present', mounts=[(cache_dir, str(Path(profile['loaderCache']).parent))], expect=False)
        icu = Path(next(row['path'] for row in profile['files'] if row['path'].endswith('/libicuuc.so.78.3'))).parent
        changed_icu = output/'changed-icu'
        shutil.copytree(icu, changed_icu, symlinks=True)
        changed_icu.chmod(0o700)
        link = changed_icu/'libicuuc.so'
        assert link.is_symlink()
        old_target = os.readlink(link)
        new_target = 'libicuuc.so.78.3' if old_target != 'libicuuc.so.78.3' else 'libicuuc.so.78'
        assert sha(link) == sha(changed_icu/new_target)
        link.unlink()
        link.symlink_to(new_target)
        native('same-byte ICU symlink retarget', mounts=[(changed_icu, icu)], expect=False)
        native('after namespace mutations accepted')
        # An imported package target must prove structural neutrality. Name and
        # package location alone never authorize source changes or task execution.
        package = fixture/'packages'
        package.mkdir()
        target = package/'Binder.targets'
        original = project.read_text()
        project.write_text(original.replace('<TargetFramework>', '<NuGetPackageRoot>'+str(package)+'/</NuGetPackageRoot><TargetFramework>')
                           .replace('</Project>', '<Import Project="$(NuGetPackageRoot)Binder.targets" /></Project>'))
        neutral = '''<Project><PropertyGroup><_Microsoft_Extensions_Configuration_Binder_Compatible_TargetFramework>$([MSBuild]::IsTargetFrameworkCompatible('$(TargetFramework)', 'net8.0'))</_Microsoft_Extensions_Configuration_Binder_Compatible_TargetFramework><InterceptorsPreviewNamespaces>$(InterceptorsPreviewNamespaces);Test</InterceptorsPreviewNamespaces></PropertyGroup><Target Name="Compatible" BeforeTargets="CoreCompile"><Message Text="neutral" /></Target></Project>'''
        for label, xml, reusable in [
            ('neutral compatibility target', neutral, True),
            ('unknown function', neutral.replace("$([MSBuild]::IsTargetFrameworkCompatible('$(TargetFramework)', 'net8.0'))", "$([System.IO.File]::Exists('unknown'))"), False),
            ('source item mutation', neutral.replace('<Message Text="neutral" />', '<ItemGroup><Compile Include="B.fs" /></ItemGroup>'), False),
            ('unexecuted arbitrary task', neutral.replace('BeforeTargets="CoreCompile"', 'BeforeTargets="NeverRun"').replace('<Message Text="neutral" />', '<Exec Command="false" />'), False),
            ('dynamic initial target', neutral.replace('<Project>', '<Project InitialTargets="$(UnknownInitialTarget)">'), False),
        ]:
            target.write_text(xml)
            _, candidate = evaluate(label.replace(' ', '-'))
            passed = candidate['projects'][0]['membershipReusable'] == reusable
            report['rows'].append({'case': label, 'passed': passed, 'diagnostics': candidate['projects'][0]['membershipDiagnostics']})
            assert passed, report['rows'][-1]
    except Exception as error:
        report['failures'].append(str(error))
    report['passed'] = not report['failures'] and all(row['passed'] for row in report['rows'])
    (output/'report.json').write_text(json.dumps(report, indent=2)+'\n')
    print(json.dumps({'passed':report['passed'],'cases':len(report['rows']),'failures':report['failures'],'report':str(output/'report.json')}))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    sys.exit(main())
