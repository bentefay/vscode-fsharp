"""Authored Cosmos foreign-project coverage oracle; read-only, no compilation."""
import hashlib
import json
import os
from pathlib import Path


def main():
    output = Path(os.environ['FSHARP_CONTEXT_OUTPUT']).resolve()
    output.mkdir(parents=True, exist_ok=False)
    model_path = Path(os.environ['FSHARP_CONTEXT_MODEL']).resolve()
    environment_path = Path(os.environ['FSHARP_CONTEXT_ENVIRONMENT']).resolve()
    model = json.loads(model_path.read_text())
    environment = json.loads(environment_path.read_text())
    rows = []
    def record(case, passed, **facts):
        rows.append({'case': case, 'passed': passed, **facts})
    # These C# consumers are deliberately absent from the represented F# graph.
    # Their existing DLL declarations must therefore be external metadata,
    # never excluded as source-owned and then treated as proven absence.
    names = {'Common.ErxService.dll', 'Common.HealthIdentifierService.dll'}
    foreign = sorted({binding['path'] for project in model['projects']
                      for binding in project['referenceBindings']
                      if Path(binding['path']).name in names})
    record('authored-foreign-project-inputs-present', {Path(p).name for p in foreign} == names,
           paths=foreign)
    record('represented-assembly-ownership-version', model.get('assemblyOwnershipVersion') == 1)
    owned = {p for project in model['projects'] for p in project['workspaceAssemblyReferences']}
    witnessed = {p['path']: p['sha256'] for p in environment['inputHashes']}
    project_witnessed = {p['path']: p['sha256'] for p in model['projectInputHashes']}
    for path in foreign:
        bindings = [b for p in model['projects'] for b in p['referenceBindings'] if b['path'] == path]
        record('foreign-reference-is-external:'+path, all(b['isWorkspace'] is False for b in bindings)
               and path not in owned and path not in environment['workspaceAssemblies'])
        digest = hashlib.sha256(Path(path).read_bytes()).hexdigest() if Path(path).is_file() else 'missing'
        record('foreign-project-bytes-witnessed:'+path, project_witnessed.get(path) == digest)
        record('foreign-metadata-bytes-witnessed:'+path, digest != 'missing' and witnessed.get(path) == digest)
    # FCS can select a reference or implementation image. Every selected foreign
    # binding must retain a positive declaration inventory, not merely a hash.
    selected = [b for b in environment['referenceBindings'] if Path(b['path']).name in names]
    record('both-foreign-assemblies-selected', {Path(b['path']).name for b in selected} == names)
    for binding in selected:
        path = binding['path']
        declarations = [d['identity']['fullName'] for values in environment['typeNames'].values()
                        for d in values if d['identity']['assemblyPath'] == path]
        record('selected-foreign-type-inventory:'+path, binding['isWorkspace'] is False and bool(declarations),
               declarations=declarations)
    report = {'kind': 'authored-cosmos-foreign-project-coverage', 'rows': rows,
              'model': str(model_path), 'environment': str(environment_path),
              'modelSha256': hashlib.sha256(model_path.read_bytes()).hexdigest(),
              'environmentSha256': hashlib.sha256(environment_path.read_bytes()).hexdigest(),
              'cosmosInputsModified': False, 'helperStarts': 0,
              'passed': all(row['passed'] for row in rows)}
    (output/'report.json').write_text(json.dumps(report, indent=2)+'\n')
    print(json.dumps({'passed': report['passed'], 'observations': len(rows),
                      'failedCases': [r['case'] for r in rows if not r['passed']]}))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
