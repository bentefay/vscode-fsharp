#!/usr/bin/env python3
"""Disposable real producer controls; separate safety passes from profile availability."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]


def main():
    output = Path(os.environ['FSHARP_CONTEXT_OUTPUT']).resolve()
    output.mkdir(parents=True, exist_ok=False)
    fixture = output / 'fixture'
    fixture.mkdir()
    sdk = '10.0.404'
    (fixture / 'global.json').write_text(json.dumps({'sdk': {'version': sdk, 'rollForward': 'disable'}}))
    (fixture / 'NuGet.Config').write_text('<configuration><packageSources><clear /></packageSources></configuration>')
    project = fixture / 'P.fsproj'
    project.write_text('''<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup>
<TargetFramework>net10.0</TargetFramework><DisableImplicitFSharpCoreReference>true</DisableImplicitFSharpCoreReference>
<RestorePackagesWithLockFile>true</RestorePackagesWithLockFile><NuGetAudit>false</NuGetAudit>
</PropertyGroup><ItemGroup><Compile Include="A.fs"/><Compile Include="B.fs"/>
<Reference Include="FSharp.Core"><HintPath>$(MSBuildToolsPath)/FSharp/FSharp.Core.dll</HintPath></Reference>
</ItemGroup></Project>''')
    (fixture / 'packages.lock.json').write_text('{"version":1,"dependencies":{"net10.0":{}}}')
    (fixture / 'A.fs').write_text('module Types\ntype Identifier = Identifier of int\n')
    (fixture / 'B.fs').write_text('module Consumer\nlet useIdentifier (value: Types.Identifier) = value\n')
    source_hashes = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in fixture.iterdir() if p.is_file()}
    report = {'kind': 'current-project-context-qualification', 'required': [], 'safety': [], 'blocked': [],
              'scope': 'Disposable explicit project evaluation, no Cosmos restore/build, no semantic snapshot or editor execution'}
    dotnet = os.environ.get('FSHARP_NAVIGATOR_DOTNET', 'dotnet')
    # This fixture has no NuGet package dependencies and no package sources.
    restored = subprocess.run([dotnet, 'restore', str(project), '--locked-mode', '--nologo', '-v:q'],
                              text=True, capture_output=True, timeout=60)
    (output / 'restore.log').write_text(restored.stdout + restored.stderr)
    assert restored.returncode == 0, restored.stdout + restored.stderr
    report['toolchain'] = subprocess.check_output([dotnet, '--info'], text=True, timeout=15)
    def evaluate(label, changes=None):
        destination = output / (label + '.json')
        env = dict(os.environ, **(changes or {}))
        command = [str(ROOT/'cli/bin/run'), 'projects', 'evaluate', '--root', str(fixture),
                   '--output', str(destination), '--trace-dir', str(output/(label+'-traces')),
                   '--timeout-ms', '15000', '--metrics', str(output/(label+'-metrics.json'))]
        result = subprocess.run(command, env=env, text=True, capture_output=True, timeout=30)
        (output/(label+'.log')).write_text(result.stdout+result.stderr)
        return result, json.loads(destination.read_text())

    baseline_process, baseline = evaluate('baseline')
    assert baseline_process.returncode == 0 and len(baseline['projects']) == 1
    report['required'].append({'case': 'current SDK reusable membership', 'passed': baseline['projects'][0]['membershipReusable'],
                               'diagnostics': baseline['projects'][0]['membershipDiagnostics']})
    for label, variables, message in [
        ('locale-path', {'LOCPATH': str(output/'locale-input')}, 'LOCPATH'),
        ('culture-en', {'LANG': 'en_US.UTF-8', 'LC_ALL': 'en_US.UTF-8'}, None),
        ('culture-tr', {'LANG': 'tr_TR.UTF-8', 'LC_ALL': 'tr_TR.UTF-8'}, None),
        ('loader-override', {'LD_LIBRARY_PATH': str(output/'library-input')}, 'LD_LIBRARY_PATH'),
    ]:
        process, model = evaluate(label, variables)
        assert process.returncode == 0, (label, process.stdout, process.stderr)
        reusable = all(p['membershipReusable'] for p in model['projects'])
        diagnostics = [d for p in model['projects'] for d in p['membershipDiagnostics']]
        if message:
            passed = not reusable and any(message in d for d in diagnostics)
            report['safety'].append({'case': label, 'passed': passed, 'diagnostics': diagnostics})
            assert passed, diagnostics
        else:
            report['required'].append({'case': label+' reusable membership', 'passed': reusable, 'diagnostics': diagnostics})
    # A broken project must not discard already evaluated peers or report a
    # complete graph. It is never used for an exact import or metadata export.
    (fixture/'Broken.fsproj').write_text('<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework></PropertyGroup><Import Project="missing.props" /></Project>')
    failed, partial = evaluate('partial')
    retained = failed.returncode != 0 and partial['completeness'] == 'unavailable' and any(p['path'] == str(project) for p in partial['projects']) and any('Broken.fsproj' in d for d in partial['diagnostics'])
    report['safety'].append({'case': 'retain healthy project and project-specific failure', 'passed': retained, 'diagnostics': partial['diagnostics']})
    assert retained, partial
    report['sourceInputsUnchanged'] = all(hashlib.sha256((fixture/name).read_bytes()).hexdigest() == digest for name, digest in source_hashes.items())
    assert report['sourceInputsUnchanged']
    # A CLI timeout must fail without publishing a model. The CLI owns and
    # terminates the helper process group; this exercises the real launch path.
    timed = subprocess.run([str(ROOT/'cli/bin/run'), 'projects', 'evaluate', '--root', str(fixture),
                            '--output', str(output/'timeout-model.json'), '--timeout-ms', '1',
                            '--metrics', str(output/'timeout-metrics.json')],
                           text=True, capture_output=True, timeout=15)
    (output/'timeout.log').write_text(timed.stdout+timed.stderr)
    bounded = timed.returncode != 0 and 'timeout after 1ms' in timed.stdout+timed.stderr and not (output/'timeout-model.json').exists()
    report['safety'].append({'case': 'bounded real helper timeout publishes no model', 'passed': bounded})
    assert bounded, timed.stdout+timed.stderr
    report['blocked'] += ['Full native project/assets/signature stale/restart recovery is outside this producer probe',
                          'Loader-cache, archive-byte and symlink mutation acceptance controls require a reviewed Nix profile; not executed',
                          'Metadata producer and packaged editor qualification are separate gates']
    if not all(row['passed'] for row in report['required']):
        report['blocked'] += ['Native stale/restart positive recovery requires an initially accepted producer certificate',
                              'No reusable settings or metadata generation, editor action unavailable']
    report['passed'] = all(row['passed'] for row in report['required']+report['safety']) and not report['blocked']
    (output/'report.json').write_text(json.dumps(report, indent=2)+'\n')
    print(json.dumps({'passed': report['passed'], 'requiredPasses': sum(row['passed'] for row in report['required']),
                      'requiredFailures': sum(not row['passed'] for row in report['required']),
                      'safetyPasses': sum(row['passed'] for row in report['safety']), 'report': str(output/'report.json')}))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    sys.exit(main())
