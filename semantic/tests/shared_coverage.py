#!/usr/bin/env python3
"""Real binary-only shared-job coverage regression; requires an evaluated model."""
import json
import os
from pathlib import Path
import subprocess
from smoke import DOTNET, ENV, HELPER, selected_sdk


def main():
    output = Path(os.environ['FSHARP_CONTEXT_OUTPUT']).resolve()
    output.mkdir(parents=True, exist_ok=False)
    model = json.loads(Path(os.environ['FSHARP_CONTEXT_MODEL']).read_text())
    references = sorted({p for project in model['projects'] for p in project['assemblyReferences'] if Path(p).is_file()})
    owned = sorted({p for project in model['projects'] for p in [project['outputPath'], *project['workspaceAssemblyReferences']] if p})
    target = next(p for p in references if Path(p).name == 'NodaTime.dll')
    assert any(Path(p).name == 'FSharp.Data.dll' for p in references)
    rows = []
    def invoke(label, refs, assemblies, workspace):
        destination = output/label
        request = {'id':1,'method':'metadata/prepare-experimental','params':{
            'referencePaths':refs,'assemblyPaths':assemblies,'workspaceAssemblyPaths':workspace,
            'outputDirectory':str(destination),'maxWorkingSetMb':1024,'timeoutMilliseconds':120000}}
        process = subprocess.run([str(DOTNET),str(HELPER),'--once'],env=ENV,input=json.dumps(request)+'\n',text=True,capture_output=True,timeout=130)
        (output/(label+'.log')).write_text(process.stdout+process.stderr)
        assert process.returncode == 0, process.stderr
        return json.loads(process.stdout), destination
    response, destination = invoke('provider-rejected',references,[target],owned)
    rejected = 'error' in response and 'Shared preparation requires a complete inventory' in response['error']['message']
    rejected = rejected and not destination.exists() and not list(output.glob('.binary-job-*'))
    rows.append({'case':'partial provider inventory never publishes exact shared generation','passed':rejected,'response':response})
    if rejected:
        core = str(selected_sdk()/'FSharp/FSharp.Core.dll')
        response, destination = invoke('complete-accepted',[core],[core],[])
        value = response.get('result',{})
        environment = json.loads((destination/'builtins.json').read_text()) if destination.exists() else {}
        accepted = value.get('completeness') == 'exact' and environment.get('schemaVersion') == 2 and environment.get('completeness') == 'exact' and 'unknownDomains' not in environment
        rows.append({'case':'ordinary complete shared inventory remains supported','passed':accepted})
    report={'rows':rows,'passed':all(row['passed'] for row in rows),'scope':'Actual binary-only producer; no Cosmos source/project checks or editor execution'}
    (output/'report.json').write_text(json.dumps(report,indent=2)+'\n')
    print(json.dumps({'passed':report['passed'],'rows':len(rows),'report':str(output/'report.json')}))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
