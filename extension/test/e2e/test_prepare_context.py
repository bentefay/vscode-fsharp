import importlib.util, json, os, subprocess, sys, tempfile, time, unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location('prepareContext', Path(__file__).with_name('prepareContext.py'))
prepare = importlib.util.module_from_spec(spec); spec.loader.exec_module(prepare)


class PreparationGuards(unittest.TestCase):
    def test_protected_assets_cannot_be_allowed_as_generated_changes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp); (root/'obj').mkdir()
            (root/'A.fs').write_text('module A\n')
            (root/'obj/project.assets.json').write_text('{}')
            baseline = prepare.snapshot(root)
            (root/'obj/project.assets.json').write_text('{"changed":true}')
            with self.assertRaisesRegex(AssertionError, 'Protected'):
                prepare.check_changes(baseline, prepare.snapshot(root), ['obj/project.assets.json'])

    def test_only_explicit_generated_paths_may_change(self):
        before = {'protected': {'A.fs':'old'}, 'generated': {'obj/Info.fs':'old'}}
        after = {'protected': {'A.fs':'old'}, 'generated': {'obj/Info.fs':'new'}}
        self.assertEqual(prepare.check_changes(before, after, ['obj/Info.fs'])['generated'], ['obj/Info.fs'])
        after['generated']['bin/output.dll'] = 'new assembly'
        with self.assertRaisesRegex(AssertionError, 'Unexpected'):
            prepare.check_changes(before, after, ['obj/Info.fs'])

    def test_finalized_environment_and_native_hash_gate_before_launch(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp); request = root/'spec.json'; native = root/'native'
            native.write_bytes(b'packaged')
            request.write_text(json.dumps({'schemaVersion':1,'kind':'explicit-four-project-editor-preparation','nativeSha256':'wrong'}))
            with self.assertRaisesRegex(AssertionError, 'FN_DEVENV'):
                prepare.prepare(request, {}, native, prepare.digest(native), {}, root, {})
            env={'FN_DEVENV':'1','TEMP':tmp,'TMP':tmp,'TMPDIR':tmp,'FSHARP_NAVIGATOR_TMPDIR':tmp}
            with self.assertRaisesRegex(AssertionError, 'packaged native'):
                prepare.prepare(request, {}, native, prepare.digest(native), env, root, {})
            self.assertFalse((root/'prepared-generation').exists())

    def test_msbuild_property_names_match_environment_case_insensitively(self):
        import hashlib
        value = hashlib.sha256(b"en_AU").hexdigest()
        prepare.validate_environment_inputs([{'name':'Language','sha256':value}], {'LANGUAGE':'en_AU'})
        with self.assertRaisesRegex(AssertionError, 'selector mismatch'):
            prepare.validate_environment_inputs([{'name':'TEMP','sha256':value}], {'TEMP':'different'})
        with self.assertRaisesRegex(AssertionError, 'Conflicting'):
            prepare.validate_environment_inputs([], {'Language':'one','LANGUAGE':'two'})

    def test_explicit_project_set_is_bounded_exact_and_inside_audited_repository(self):
        root = Path('/audited/repository')
        paths = [str(root/f'Project{i}.fsproj') for i in range(7)]
        prepare.validate_project_set({'kind':'explicit-project-editor-preparation','expectedProjects':paths}, root)
        for wrong in [paths+[paths[0]], [str(root/f'P{i}.fsproj') for i in range(9)], ['/outside/P.fsproj'], []]:
            with self.assertRaises(AssertionError):
                prepare.validate_project_set({'kind':'explicit-project-editor-preparation','expectedProjects':wrong}, root)
        with self.assertRaises(AssertionError):
            prepare.validate_project_set({'kind':'explicit-four-project-editor-preparation','expectedProjects':paths}, root)

    def test_whole_command_timeout_cleans_separately_grouped_descendant(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp); marker = root/'pid.json'; measurement = {}
            child_code = 'import time; time.sleep(20)'
            code = 'import json,subprocess,sys,time; p=subprocess.Popen([sys.executable,"-c",sys.argv[2]],start_new_session=True); open(sys.argv[1],"w").write(json.dumps({"pid":p.pid})); time.sleep(20)'
            with (root/'log').open('w') as log, self.assertRaises(TimeoutError):
                prepare.bounded_command([sys.executable,'-c',code,str(marker),child_code],dict(os.environ),log,measurement,timeout=.4)
            self.assertTrue(marker.exists())
            self.assertTrue(measurement['timedOut'])
            self.assertGreaterEqual(measurement['processesObserved'],2)
            self.assertEqual(measurement['remainingOwnedProcesses'],[])
            pid=json.loads(marker.read_text())['pid']
            self.assertNotIn(pid,{p for p,e in prepare.process_table().items() if e['state']!='Z'})


if __name__ == '__main__': unittest.main()
