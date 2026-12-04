"""Build the private, authored Email.fs packaged-editor regression manifest.

Inputs stay outside git. No native query, restore, build, preparation or source
write is used to construct the oracle. Run through cli/bin/run test email-editor.
"""
import argparse
import copy
import hashlib
import json
import os
from pathlib import Path

SOURCE = 'common/server/src/Common.Application/Email.fs'
PROJECT = 'common/server/src/Common.Application/Common.Application.fsproj'
SOURCE_SHA = '9799eccfb592950f42ad644af8a4f1885ea8076333d94c6c5011c0a71fbd61a1'
XML_SHA = 'af2d02215d3f5f983216cc75caa98247c9ffedf85921d014e3c477892c5c2097'
CONFIG = 'AmazonSimpleEmailServiceConfig'
REQUEST = 'SendEmailRequest'


def build(root, xml):
    source = (root / SOURCE).read_bytes()
    documentation = xml.read_bytes()
    if hashlib.sha256(source).hexdigest() != SOURCE_SHA or hashlib.sha256(documentation).hexdigest() != XML_SHA:
        raise ValueError('Pinned Email.fs or AWSSDK.SimpleEmail 4.0.100.21 XML changed; review the literal oracle before updating pins')
    text = source.decode()
    assert text.splitlines()[22][17:47] == CONFIG
    expected = {}
    for token, line, start, end in [(CONFIG, 6, 43, 73), (REQUEST, 11429, 49, 65)]:
        assert documentation.decode().splitlines()[line][start:end] == token
        target = {'file': os.path.relpath(xml, root), 'text': token,
                  'range': {'start': {'line': line, 'character': start}, 'end': {'line': line, 'character': end}}}
        expected[token] = {'kind': 'candidates', 'candidateSet': 'exact', 'required': [target], 'target': target,
                           'pickerContains': ['Installed package documentation; project binding and implementation unverified']}
    query = {'file': SOURCE, 'line': 22, 'character': 17, 'token': CONFIG}
    cold = {'id': 'email-ses-config-cold', 'fixture': 'cosmos', 'ruleId': 'external-record-field-type',
            'query': query, 'expected': expected[CONFIG],
            'oracle': {'authoredBeforeExecution': True, 'assemblyVersion': '4.0.100.21',
                       'explanation': 'Installed SDK XML type entry, not a proven binding or implementation. Literal UTF-16 spans are pinned independently of the engine.'}}
    ready = dict(copy.deepcopy(cold), id='email-ses-config-ready', awaitIndexReady=True)
    dirty = copy.deepcopy(cold)
    dirty.update(id='email-ses-config-dirty', edit={'file': SOURCE, 'text': text.replace(CONFIG, REQUEST),
                 'baseline': {'query': copy.deepcopy(query), 'expected': expected[CONFIG]}})
    dirty['query']['token'] = REQUEST
    dirty['expected'] = copy.deepcopy(expected[REQUEST])
    dirty['expected']['forbidden'] = [expected[CONFIG]['target']]
    restart = dict(copy.deepcopy(cold), id='email-ses-config-restart', restartBackend=True)
    return {'schemaVersion': 1, 'suite': 'cosmos-email-unprepared-documentation-choices',
            'fixtures': [{'id': 'cosmos', 'project': PROJECT, 'files': {SOURCE: text, PROJECT: (root / PROJECT).read_text()}}],
            'cases': [cold, ready, dirty, restart], 'externalInputs': [{'path': str(xml), 'sha256': XML_SHA}]}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', required=True, type=Path)
    parser.add_argument('--xml', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    try:
        manifest = build(args.root.resolve(), args.xml.resolve())
    except (ValueError, OSError, AssertionError) as error:
        parser.exit(2, f'BLOCKED: authored Email.fs inputs unavailable or changed: {error}\n')
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(manifest, indent=2) + '\n')
