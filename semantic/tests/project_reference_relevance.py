"""Authored evaluated ReferenceOutputAssembly controls, without source builds."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[2]


def main():
    output = Path(os.environ['FSHARP_CONTEXT_OUTPUT']).resolve()
    output.mkdir(parents=True, exist_ok=False)
    seed = Path(os.environ['FSHARP_CONTEXT_FIXTURE']).resolve()
    fixture = output/'fixture'
    shutil.copytree(seed, fixture)
    helper = Path(os.environ['FSHARP_CONTEXT_HELPER']).resolve()
    project = fixture/'P.fsproj'
    original = project.read_text()
    pattern = r'<ProjectReference Include="csharp/C.csproj"\s*/>'
    assert len(re.findall(pattern, original)) == 1
    binaries = {str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in fixture.rglob('*')
                if p.suffix in {'.dll', '.pdb'}}
    report = {'kind': 'evaluated-project-reference-relevance', 'rows': [], 'errors': [],
              'helperSha256': hashlib.sha256(helper.read_bytes()).hexdigest(),
              'fixture': str(fixture), 'sourceCompilation': False, 'cosmosInputsModified': False}
    cases = [
        ('default-selected', '<ProjectReference Include="csharp/C.csproj"/>', '', True, True, True),
        ('attribute-excluded', '<ProjectReference Include="csharp/C.csproj" ReferenceOutputAssembly="false"/>', '', False, False, True),
        ('child-excluded', '<ProjectReference Include="csharp/C.csproj"><ReferenceOutputAssembly>false</ReferenceOutputAssembly></ProjectReference>', '', False, False, True),
        ('explicit-selected', '<ProjectReference Include="csharp/C.csproj" ReferenceOutputAssembly="true"/>', '', True, True, True),
        ('property-excluded', '<ProjectReference Include="csharp/C.csproj" ReferenceOutputAssembly="$(EmitForeign)"/>', '<EmitForeign>false</EmitForeign>', False, False, True),
        ('property-selected', '<ProjectReference Include="csharp/C.csproj" ReferenceOutputAssembly="$(EmitForeign)"/>', '<EmitForeign>true</EmitForeign>', True, True, True),
        ('empty-default-selected', '<ProjectReference Include="csharp/C.csproj" ReferenceOutputAssembly=""/>', '', True, True, True),
        ('unknown-value', '<ProjectReference Include="csharp/C.csproj" ReferenceOutputAssembly="maybe"/>', '', None, False, True),
        ('condition-omitted', '<ProjectReference Include="csharp/C.csproj" Condition="\'$(EmitForeign)\' == \'true\'"/>', '<EmitForeign>false</EmitForeign>', None, False, False),
    ]
    try:
        for label, reference, properties, expected, selected, present in cases:
            project.write_text(re.sub(pattern, lambda _: reference, original).replace('</PropertyGroup>', properties+'</PropertyGroup>', 1))
            model_path = output/(label+'.json')
            command = [ROOT/'cli/bin/run', 'projects', 'evaluate', '--root', fixture,
                       '--helper', helper, '--output', model_path, '--trace-dir', output/(label+'-traces'),
                       '--timeout-ms', '60000', '--metrics', output/(label+'-metrics.json')]
            result = subprocess.run(list(map(str, command)), text=True, capture_output=True, timeout=90)
            (output/(label+'.log')).write_text(result.stdout+result.stderr)
            assert result.returncode == 0, (label, result.stdout[-2000:], result.stderr[-2000:])
            model = json.loads(model_path.read_text())
            row = next(p for p in model['projects'] if p['path'] == str(project))
            edges = row['projectReferenceBindings']
            effective = [p for p in row['assemblyReferences'] if Path(p).name == 'C.dll']
            passed = (len(edges) == 1 and 'referenceOutputAssembly' in edges[0]
                      and edges[0]['referenceOutputAssembly'] == expected
                      and edges[0]['assemblyPaths'] == effective) if present else not edges and not row['references']
            passed = passed and bool(effective) == selected
            report['rows'].append({'case': label, 'passed': passed, 'expectedReferenceOutputAssembly': expected,
                                   'expectedSelected': selected, 'edges': edges, 'effectiveImages': effective})
    except Exception as error:
        report['errors'].append(str(error))
    finally:
        project.write_text(original)
    after = {str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in fixture.rglob('*')
             if p.suffix in {'.dll', '.pdb'}}
    report['binariesUnchanged'] = binaries == after
    report['passed'] = not report['errors'] and report['binariesUnchanged'] and len(report['rows']) == len(cases) and all(row['passed'] for row in report['rows'])
    (output/'report.json').write_text(json.dumps(report, indent=2)+'\n')
    print(json.dumps({'passed': report['passed'], 'observations': len(report['rows']),
                      'failedCases': [r['case'] for r in report['rows'] if not r['passed']], 'errors': report['errors']}))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
