#!/usr/bin/env python3
"""Qualify the two current CubCare.Application membership blockers offline."""
import hashlib
import json
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
EXPECTED = '5d2e092d501c1b4eeaff141eb69e12809f8235290ee7ad0269044cbfb40ddafc'


def main():
    out = Path(os.environ['FSHARP_CONTEXT_OUTPUT']).resolve()
    out.mkdir(parents=True, exist_ok=False)
    fixture = out/'fixture'
    fixture.mkdir()
    source = Path.home()/'.nuget/packages/microsoft.playwright/1.61.0/buildTransitive/Microsoft.Playwright.targets'
    original = source.read_bytes()
    assert hashlib.sha256(original).hexdigest() == EXPECTED
    package = fixture/'packages/microsoft.playwright/1.61.0/buildTransitive'
    package.mkdir(parents=True)
    target = package/'Microsoft.Playwright.targets'
    target.write_bytes(original)
    (fixture/'global.json').write_text('{"sdk":{"version":"10.0.404","rollForward":"disable"}}')
    (fixture/'NuGet.Config').write_text('<configuration><packageSources><clear /></packageSources></configuration>')
    (fixture/'A.fs').write_text('module A\nlet value = 1\n')
    (fixture/'B.fs').write_text('module B\nlet value = A.value\n')
    cs = fixture/'csharp'
    cs.mkdir()
    (cs/'Class.cs').write_text('public class FixtureClass {}\n')
    (cs/'C.csproj').write_text('<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework><NuGetAudit>false</NuGetAudit><RestorePackagesWithLockFile>true</RestorePackagesWithLockFile></PropertyGroup></Project>')
    project = fixture/'P.fsproj'
    project.write_text('''<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework><DisableImplicitFSharpCoreReference>true</DisableImplicitFSharpCoreReference><NuGetAudit>false</NuGetAudit><RestorePackagesWithLockFile>true</RestorePackagesWithLockFile></PropertyGroup><ItemGroup><Compile Include="A.fs"/><Compile Include="B.fs"/><Reference Include="FSharp.Core"><HintPath>$(MSBuildToolsPath)/FSharp/FSharp.Core.dll</HintPath></Reference><ProjectReference Include="csharp/C.csproj"/></ItemGroup></Project>''')
    def command(args, label, env=None):
        p = subprocess.run(list(map(str,args)),env=env,text=True,capture_output=True,timeout=90)
        (out/(label+'.log')).write_text(p.stdout+p.stderr)
        assert p.returncode == 0, (label,p.stdout[-1000:],p.stderr[-1000:])
    dotnet = os.environ.get('FSHARP_NAVIGATOR_DOTNET','dotnet')
    command([dotnet,'restore',project,'--nologo','-v:q'], 'offline-restore')
    command([dotnet,'build',cs/'C.csproj','--no-restore','--nologo','-v:q','-nodeReuse:false','-p:UseSharedCompilation=false'], 'fixture-csharp-build')
    report = {'kind':'current-consumer-membership-controls','rows':[],'failures':[], 'sourceTargetSha256':EXPECTED}
    def evaluate(label, expected, env=None):
        output = out/(label+'.json')
        command([ROOT/'cli/bin/run','projects','evaluate','--root',fixture,'--output',output,
                 '--trace-dir',out/(label+'-traces'),'--timeout-ms','60000'],label,env)
        model = json.loads(output.read_text())
        p = model['projects'][0]
        report['rows'].append({'case':label,'passed':p['membershipReusable']==expected,'expectedReusable':expected,'diagnostics':p['membershipDiagnostics']})
        return p
    try:
        baseline = evaluate('sdk-csharp-import',True)
        project.write_text(project.read_text().replace('<TargetFramework>', '<NuGetPackageRoot>'+str(fixture/'packages')+'/</NuGetPackageRoot><TargetFramework>').replace('</Project>', '<Import Project="$(NuGetPackageRoot)microsoft.playwright/1.61.0/buildTransitive/Microsoft.Playwright.targets" /></Project>'))
        healthy = evaluate('reviewed-playwright',True)
        for value in ['none','linux-x64','unknown']:
            changed = evaluate('platform-'+value,True,dict(os.environ,PlaywrightPlatform=value))
            assert changed['files']==healthy['files'] and changed['compilerArgs']==healthy['compilerArgs']
        assert healthy['files']==baseline['files'] and healthy['compilerArgs']==baseline['compilerArgs']
        project_text = project.read_text()
        project.write_text(project_text.replace('</PropertyGroup>', '<DefineConstants>$(DefineConstants);@(_PlaywrightPlatforms)</DefineConstants></PropertyGroup>'))
        evaluate('custom-packaging-state-consumer',False)
        project.write_text(project_text)
        text = original.decode()
        mutations = {
            'source-item':text.replace('<Content Include="@(_PlaywrightCopyItems)">','<Compile Include="B.fs"/><Content Include="@(_PlaywrightCopyItems)">'),
            'compiler-property':text.replace('<PropertyGroup>','<PropertyGroup><OtherFlags>--define:MUTATED</OtherFlags>',1),
            'unexecuted-task':text.replace('</Project>','<Target Name="Unknown" BeforeTargets="NeverRun"><Exec Command="false" /></Target></Project>'),
            'package-byte-change':text.replace('PreserveNewest','Always'),
        }
        for label, value in mutations.items():
            target.write_text(value)
            evaluate(label,False)
        target.write_bytes(original)
        evaluate('restore-reviewed-target',True)
    except Exception as error:
        report['failures'].append(str(error))
    report['passed']=not report['failures'] and all(row['passed'] for row in report['rows'])
    (out/'report.json').write_text(json.dumps(report,indent=2)+'\n')
    print(json.dumps(report))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
