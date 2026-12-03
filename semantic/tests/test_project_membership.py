"""Offline authored controls for current test-package membership qualification."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
TARGETS = {
    'microsoft.codecoverage/18.12.0/build/netstandard2.0/Microsoft.CodeCoverage.targets':
        'b705fe9195883fad3cb209c6788ef071c1d8fc5d4f088ec89acce98d3955edde',
    'microsoft.net.test.sdk/18.12.0/build/net8.0/Microsoft.NET.Test.Sdk.targets':
        '698aafe94e21f817268516d5c31ba7c98b51fa868d26a5e360047d1d2f363e73',
}


def main():
    out = Path(os.environ['FSHARP_CONTEXT_OUTPUT']).resolve()
    out.mkdir(parents=True, exist_ok=False)
    fixture = out/'fixture'
    fixture.mkdir()
    originals = {}
    for relative, expected in TARGETS.items():
        raw = (Path.home()/'.nuget/packages'/relative).read_bytes()
        assert hashlib.sha256(raw).hexdigest() == expected
        target = fixture/'packages'/relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(raw)
        originals[target] = raw
    (fixture/'NuGet.Config').write_text('<configuration><packageSources><clear /></packageSources></configuration>')
    (fixture/'global.json').write_text('{"sdk":{"version":"10.0.404","rollForward":"disable"}}')
    (fixture/'A.fs').write_text('module A\nlet value = 1\n')
    (fixture/'B.fs').write_text('module B\nlet value = A.value\n')
    project = fixture/'P.fsproj'
    initial = '''<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework><GenerateProgramFile>false</GenerateProgramFile><DisableImplicitFSharpCoreReference>true</DisableImplicitFSharpCoreReference><NuGetAudit>false</NuGetAudit><RestorePackagesWithLockFile>true</RestorePackagesWithLockFile></PropertyGroup><ItemGroup><Compile Include="A.fs"/><Compile Include="B.fs"/><Reference Include="FSharp.Core"><HintPath>$(MSBuildToolsPath)/FSharp/FSharp.Core.dll</HintPath></Reference></ItemGroup></Project>'''
    project.write_text(initial)
    def run(args, name):
        p = subprocess.run(list(map(str, args)), text=True, capture_output=True, timeout=90)
        (out/(name+'.log')).write_text(p.stdout+p.stderr)
        if p.returncode: raise RuntimeError(name+': '+p.stderr[-1000:]+p.stdout[-1000:])
    run([os.environ.get('FSHARP_NAVIGATOR_DOTNET', 'dotnet'), 'restore', project, '--nologo', '-v:q'], 'offline-restore')
    helper = Path(os.environ.get('FSHARP_CONTEXT_HELPER', str(ROOT/'semantic/bin/Release/net10.0/FSharpNavigator.Semantic.dll')))
    report = {'kind': 'test-project-membership-controls', 'rows': [], 'failures': [], 'targetHashes': TARGETS,
              'helperSha256': hashlib.sha256(helper.read_bytes()).hexdigest(), 'cosmosInputsTouched': False}
    def evaluate(name, expected):
        model_path = out/(name+'.json')
        traces = out/(name+'-traces')
        run([ROOT/'cli/bin/run', 'projects', 'evaluate', '--root', fixture, '--helper', helper,
             '--output', model_path, '--trace-dir', traces, '--timeout-ms', '60000'], name)
        model = json.loads(model_path.read_text())
        row = model['projects'][0]
        executed = sorted({target for file in traces.glob('*.json') for target in json.loads(file.read_text()).get('executedTargets', [])})
        report['rows'].append({'case': name, 'passed': row['membershipReusable'] == expected,
            'expectedReusable': expected, 'actualReusable': row['membershipReusable'],
            'diagnostics': row['membershipDiagnostics'], 'executedTargets': executed})
        return row, executed
    try:
        baseline, _ = evaluate('ordinary-sdk', True)
        qualified = initial.replace('<TargetFramework>', '<NuGetPackageRoot>'+str(fixture/'packages')+'/</NuGetPackageRoot><TargetFramework>')
        imports = ''.join('<Import Project="$(NuGetPackageRoot)'+relative+'" />' for relative in TARGETS)
        qualified = qualified.replace('</Project>', imports+'</Project>')
        project.write_text(qualified)
        current, executed = evaluate('original-test-targets', True)
        assert current['files'] == baseline['files']
        assert not set(executed) & {'GenerateProgramFile', 'MsCoverageReferencedPathMaps', 'CopyTraceDataCollectorArtifacts', 'ExcludeTraceDataCollectorArtifactsFromWasmBundle'}
        project.write_text(qualified.replace('<GenerateProgramFile>false', '<GenerateProgramFile>true'))
        evaluate('enabled-program-generation', False)
        project.write_text(qualified.replace('</PropertyGroup>', '<DefineConstants>$(DefineConstants);$(_msCoverageSdkNETCoreSdkVersion)</DefineConstants></PropertyGroup>'))
        evaluate('custom-test-state-consumer', False)
        project.write_text(qualified.replace('</PropertyGroup>', '<DefineConstants>$(DefineConstants);$(GeneratedProgramFile)</DefineConstants></PropertyGroup>'))
        evaluate('custom-generated-program-consumer', False)
        custom = fixture/'custom.xml'
        custom.write_text('<Project><PropertyGroup><DefineConstants>$(DefineConstants);$(_msCoverageSdkNETCoreSdkVersion)</DefineConstants></PropertyGroup></Project>')
        project.write_text(qualified.replace('</Project>', '<Import Project="custom.xml"/></Project>'))
        evaluate('custom-xml-test-state-consumer', False)
        project.write_text(qualified)
        for target, raw in originals.items():
            text = raw.decode()
            for label, changed in {
                'byte-change': text.replace('</Project>', '<!-- changed -->\n</Project>'),
                'source-change': text.replace('</Project>', '<ItemGroup><Compile Include="B.fs" /></ItemGroup></Project>'),
                'unexecuted-task': text.replace('</Project>', '<Target Name="Unreviewed" BeforeTargets="NeverRun"><Message Text="inert" /></Target></Project>'),
            }.items():
                target.write_text(changed)
                evaluate(target.name+'-'+label, False)
                target.write_bytes(raw)
        evaluate('restored-original-targets', True)
    except Exception as error:
        report['failures'].append(str(error))
    report['passed'] = not report['failures'] and all(row['passed'] for row in report['rows'])
    (out/'report.json').write_text(json.dumps(report, indent=2)+'\n')
    print(json.dumps({'passed': report['passed'], 'rows': len(report['rows']), 'failures': report['failures']}))
    return 0 if report['passed'] else 1


def staleness():
    """Replay a completed disposable fixture, without reevaluating or compiling."""
    sys.path.insert(0, str(ROOT/'evaluation'))
    from run import Session
    out = Path(os.environ['FSHARP_CONTEXT_OUTPUT']).resolve()
    out.mkdir(parents=True, exist_ok=False)
    model_path = Path(os.environ['FSHARP_CONTEXT_MODEL']).resolve()
    model = json.loads(model_path.read_text())
    project = model['projects'][0]
    fixture = Path(project['path']).parent
    binary = Path(os.environ.get('FSHARP_BACKEND_PATH', str(ROOT/'target/release/fsharp-navigator')))
    report = {'kind': 'test-project-native-staleness', 'rows': [], 'failures': [],
              'modelSha256': hashlib.sha256(model_path.read_bytes()).hexdigest(),
              'nativeSha256': hashlib.sha256(binary.read_bytes()).hexdigest()}
    def check(label, exact):
        session = Session([str(binary), 'daemon'], timeout=30, memory_limit_mib=0, sample_interval=.05)
        try:
            opened, startup = session.call('workspace/open', {'root': str(fixture), 'mode': 'indexed',
                'cacheDir': str(out/'cache'), 'evaluatedModelPath': str(model_path)})
            assert 'error' not in opened, opened
            response, cost = session.call('workspace/tree', {})
            stats, _ = session.call('workspace/stats', {})
            assert stats['result']['helperStarts'] == stats['result']['compilerLaunches'] == 0, stats
            passed = response.get('result', {}).get('completeness') == 'exact' if exact else 'error' in response
            report['rows'].append({'case': label, 'passed': passed, 'expectedExact': exact,
                                   'response': response, 'startup': startup, 'cost': cost,
                                   'helperStarts': stats['result']['helperStarts'],
                                   'compilerLaunches': stats['result']['compilerLaunches']})
        finally:
            session.close()
    try:
        check('fresh', True)
        check('restart', True)
        inputs = [fixture/'packages'/relative for relative in TARGETS]
        inputs += [Path(project['path']), fixture/'obj/project.assets.json']
        for path in inputs:
            raw = path.read_bytes()
            try:
                path.write_bytes(raw+b'\n')
                check(path.name+'-changed', False)
                check(path.name+'-changed-restart', False)
            finally:
                path.write_bytes(raw)
            check(path.name+'-restored', True)
    except Exception as error:
        report['failures'].append(str(error))
    report['passed'] = not report['failures'] and len(report['rows']) == 14 and all(row['passed'] for row in report['rows'])
    (out/'report.json').write_text(json.dumps(report, indent=2)+'\n')
    print(json.dumps({'passed': report['passed'], 'rows': len(report['rows']), 'failures': report['failures']}))
    return 0 if report['passed'] else 1


if __name__ == '__main__': raise SystemExit(staleness() if sys.argv[1:] == ['--staleness-only'] else main())
