#!/usr/bin/env python3
"""Authored cross-file context gate. No preparation, builds, restores or source writes."""
import argparse
import hashlib
import json
import time
from pathlib import Path
from run import Session


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', required=True, type=Path)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--settings', type=Path)
    parser.add_argument('--manifest', type=Path, default=Path(__file__).parent/'context-navigation.json')
    args = parser.parse_args()
    manifest_path = args.manifest
    manifest = json.loads(manifest_path.read_text())
    args.output.mkdir(parents=True, exist_ok=False)
    report = {'scope': 'Authored cross-file definitions; no reference-completeness or editor claim',
              'rows': [], 'lifecycle': [], 'failures': [], 'sourceHashes': {},
              'binarySha256': hashlib.sha256(args.binary.read_bytes()).hexdigest(),
              'oracleSha256': hashlib.sha256(manifest_path.read_bytes()).hexdigest()}
    for case in manifest['cases']:
        for entry in [case['query'], case['target']]:
            path = args.root / entry['file']
            report['sourceHashes'][entry['file']] = hashlib.sha256(path.read_bytes()).hexdigest()
            line = path.read_text().splitlines()[entry.get('line', entry.get('range', {}).get('start', {}).get('line'))]
            start = entry.get('character', entry.get('range', {}).get('start', {}).get('character'))
            assert line.encode('utf-16-le')[start*2:].decode('utf-16-le').startswith(entry['token']), case
    settings = json.loads(args.settings.read_text()) if args.settings else {}
    paths = {'fsharpNavigator.evaluatedModelPath': 'evaluatedModelPath',
             'fsharpNavigator.libraryCatalogPath': 'metadataPath',
             'fsharpNavigator.builtinEnvironmentPath': 'builtinEnvironmentPath'}
    for epoch in ['fresh', 'restart']:
        session = Session([str(args.binary), 'daemon'], timeout=30, memory_limit_mib=0, sample_interval=.05)
        try:
            params = {'root': str(args.root), 'mode': 'indexed', 'cacheDir': str(args.output / 'cache'),
                      **{native: settings[key] for key, native in paths.items() if key in settings}}
            opened, cost = session.call('workspace/open', params)
            report['lifecycle'].append({'epoch': epoch, 'method': 'workspace/open', 'response': opened, 'cost': cost})
            if 'error' in opened:
                raise RuntimeError(str(opened['error']))
            for state in ['discovery', 'ready']:
                if state == 'ready':
                    if args.settings:
                        # Prepared contexts load lazily and do not run raw-folder
                        # background discovery. Record explicit native import /
                        # source indexing separately from query time.
                        stats, cost = session.call('workspace/index', {})
                        report['lifecycle'].append({'epoch': epoch, 'method': 'workspace/index', 'response': stats, 'cost': cost})
                        if 'error' in stats:
                            raise RuntimeError('Native context import refused: ' + json.dumps(stats['error']))
                    # Explicit indexing returns independently of the idle
                    # indexer's status. Preserve the actual readiness barrier
                    # for both prepared and raw contexts before naming a state.
                    deadline = time.monotonic() + 90
                    while True:
                        stats, cost = session.call('workspace/stats', {})
                        background = stats.get('result', {}).get('background', {})
                        if (background.get('phase') == 'ready'
                                and background.get('discoveryComplete')
                                and background.get('indexComplete')):
                            break
                        if background.get('phase') in ['error', 'limited'] or time.monotonic() > deadline:
                            raise RuntimeError('Context readiness did not complete: ' + json.dumps(stats))
                        time.sleep(.1)
                    report['lifecycle'].append({'epoch': epoch, 'state': state, 'stats': stats, 'cost': cost})
                for case in manifest['cases']:
                    query = case['query']
                    response, cost = session.call('navigation/definition', {
                        'path': str(args.root / query['file']), 'line': query['line'], 'character': query['character']})
                    expected = {'uri': (args.root / case['target']['file']).as_uri(), 'range': case['target']['range']}
                    value = response.get('result', {})
                    passed = value.get('completeness') == 'exact' and value.get('locations') == [expected]
                    report['rows'].append({'id': case['id'], 'epoch': epoch, 'state': state, 'passed': passed,
                                           'expected': expected, 'response': response, 'cost': cost})
        except Exception as error:
            report['failures'].append({'epoch': epoch, 'error': str(error)})
        finally:
            try:
                stats, cost = session.call('workspace/stats', {})
                report['lifecycle'].append({'epoch': epoch, 'state': 'final', 'stats': stats, 'cost': cost})
                assert stats['result']['helperStarts'] == stats['result']['compilerLaunches'] == 0, stats
            except Exception as error:
                report['failures'].append({'epoch': epoch, 'error': str(error)})
            finally:
                session.close()
    report['sourcesUnchanged'] = all(hashlib.sha256((args.root / name).read_bytes()).hexdigest() == digest
                                     for name, digest in report['sourceHashes'].items())
    report['requiredObservations'] = len(manifest['cases']) * 4
    report['blockedObservations'] = report['requiredObservations'] - len(report['rows'])
    report['passed'] = report['sourcesUnchanged'] and not report['failures'] and report['blockedObservations'] == 0 and all(row['passed'] for row in report['rows'])
    report['requiredPasses'] = sum(row['passed'] for row in report['rows'])
    report['requiredFailures'] = sum(not row['passed'] for row in report['rows'])
    (args.output / 'report.json').write_text(json.dumps(report, indent=2)+'\n')
    print(json.dumps({**{key: report[key] for key in ['passed', 'requiredPasses', 'requiredFailures', 'blockedObservations', 'sourcesUnchanged']},
                      'lifecycleFailures': len(report['failures']), 'report': str(args.output/'report.json')}))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
