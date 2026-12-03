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
    selected_paths = {b['path'] for b in environment['referenceBindings'] if not b['isWorkspace']}
    selected_bindings = {b['path']: b for b in environment['referenceBindings']}
    uncovered = sorted({b['path'] for p in model['projects'] for b in p['referenceBindings']
                        if not b['isWorkspace'] and (b['path'] not in selected_paths
                        or selected_bindings[b['path']]['identity'] != b['identity']
                        or b['path'] not in witnessed)})
    record('all-selected-project-images-covered', not uncovered, uncoveredPaths=uncovered)
    for project in model['projects']:
        effective = {str((Path(project['path']).parent/arg.split(':', 1)[1].strip('"')).resolve())
                     for arg in project['compilerArgs'] if arg.startswith(('-r:', '--reference:'))}
        record('effective-compiler-reference-set:'+project['path'],
               set(project['assemblyReferences']) == effective
               and {b['path'] for b in project['referenceBindings']} == effective)
        edges = project.get('projectReferenceBindings', [])
        record('project-edge-provenance-complete:'+project['path'],
               len(edges) == len(project['references'])
               and {edge['projectPath'] for edge in edges} == set(project['references'])
               and all(set(edge['assemblyPaths']) <= effective
                       and ((edge.get('referenceOutputAssembly') is True and bool(edge['assemblyPaths']))
                            or (edge.get('referenceOutputAssembly') is False and not edge['assemblyPaths'])) for edge in edges))
        for reference in project['references']:
            if Path(reference).suffix == '.csproj':
                matching = [edge for edge in edges if edge['projectPath'] == reference]
                record('foreign-edge-has-selected-image:'+reference+':'+project['path'],
                       len(matching) == 1 and ((matching[0].get('referenceOutputAssembly') is False and not matching[0]['assemblyPaths'])
                       or (matching[0].get('referenceOutputAssembly') is True and bool(matching[0]['assemblyPaths'])
                       and all(p in selected_paths for p in matching[0]['assemblyPaths']))))
    for path in foreign:
        bindings = [b for p in model['projects'] for b in p['referenceBindings'] if b['path'] == path]
        record('foreign-reference-is-external:'+path, all(b['isWorkspace'] is False for b in bindings)
               and path not in owned and path not in environment['workspaceAssemblies'])
        digest = hashlib.sha256(Path(path).read_bytes()).hexdigest() if Path(path).is_file() else 'missing'
        record('foreign-project-bytes-witnessed:'+path, project_witnessed.get(path) == digest)
        record('foreign-metadata-bytes-witnessed:'+path, digest != 'missing' and witnessed.get(path) == digest)
        record('foreign-selected-binding-covered:'+path, path in selected_paths)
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
