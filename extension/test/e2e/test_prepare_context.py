import copy, importlib.util, json, os, subprocess, sys, tempfile, time, unittest
from unittest.mock import patch
from pathlib import Path

spec = importlib.util.spec_from_file_location('prepareContext', Path(__file__).with_name('prepareContext.py'))
prepare = importlib.util.module_from_spec(spec); spec.loader.exec_module(prepare)


class PreparationGuards(unittest.TestCase):
    def test_ready_counts_come_from_fresh_generation_without_changing_authored_oracle(self):
        manifest={'cases':[{'id':'case','awaitPreparedContext':{'fromFreshPreparation':True},'expected':{'target':'authored'}}]}
        original=copy.deepcopy(manifest)
        generated=prepare.prepared_manifest(manifest,{'validated':True,'projects':2,'files':523})
        self.assertEqual(generated['cases'][0]['awaitPreparedContext'],{'projects':2,'files':523})
        self.assertEqual(generated['cases'][0]['expected'],manifest['cases'][0]['expected'])
        self.assertEqual(manifest,original)
        with self.assertRaises(AssertionError): prepare.prepared_manifest(manifest,{'validated':False,'projects':2,'files':523})
        manifest['cases'][0]['awaitPreparedContext']['files']=516
        with self.assertRaises(AssertionError): prepare.prepared_manifest(manifest,{'validated':True,'projects':2,'files':523})

    def test_separate_evaluation_root_stays_in_audited_workspace_and_owner_set(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp); owner=root/'owner'; owner.mkdir()
            request={'sourceRepository':str(root),'evaluationRoot':str(owner),'expectedProjects':[str(owner/'A.fsproj')]}
            self.assertEqual(prepare.evaluation_root(request,{'root':str(root)}),str(owner))
            for override in [str(root.parent),str(root/'missing'),str(root)]:
                with self.assertRaises(AssertionError): prepare.evaluation_root({**request,'evaluationRoot':override},{'root':str(root)})

    def test_prepared_dirty_edits_require_explicit_pinned_source_and_ordinary_definition(self):
        prepared={'root':'/reviewed','hashes':{'/reviewed/A.fs':'hash'}}
        fixtures=[{'id':'fixture','files':{'A.fs':'module A'}}]
        case={'fixture':'fixture','edit':{'file':'A.fs','text':'// shifted\nmodule A'}}
        request={'allowedDirtyFiles':['/reviewed/A.fs']}
        prepare.validate_dirty_cases(request,prepared,fixtures,[case])
        for bad in [{}, {'allowedDirtyFiles':['/other/A.fs']}, {'allowedDirtyFiles':['/reviewed/A.fs']*2}]:
            with self.assertRaises(AssertionError): prepare.validate_dirty_cases(bad,prepared,fixtures,[case])
        with self.assertRaises(AssertionError): prepare.validate_dirty_cases(request,prepared,fixtures,[{**case,'operation':'references'}])

    def test_conditional_references_require_current_source_owner_and_signature_absence(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp); source=root/'A.fs'; source.write_text('let f value = value\n')
            condition={'id':'formal','sourcePath':str(source),'sourceSha256':prepare.digest(source),
                'projectPath':str(root/'A.fsproj'),'targetFramework':'net10.0','configuration':'Debug'}
            owner={'path':condition['projectPath'],'targetFramework':'net10.0','configuration':'Debug','files':[str(source)],'membershipReusable':True}
            result=prepare.validate_reference_conditions([condition],{'projects':[owner]})
            self.assertTrue(result[0]['verified'])
            for changed in [{'files':[str(source),str(root/'A.fsi')]},{'files':[]},{'configuration':'Release'},{'membershipReusable':False}]:
                with self.assertRaises(AssertionError): prepare.validate_reference_conditions([condition],{'projects':[{**owner,**changed}]})
            descriptor={'root':str(root),'hashes':{str(source):condition['sourceSha256']}}
            case={'operation':'references','conditionId':'formal','query':{'file':'A.fs'}}
            prepare.validate_reference_cases({'referenceConditions':[condition]},descriptor,[case])
            with self.assertRaises(AssertionError): prepare.validate_reference_cases({},descriptor,[case])
            source.write_text('let f value = value + value\n')
            with self.assertRaisesRegex(AssertionError,'source changed'): prepare.validate_reference_conditions([condition],{'projects':[owner]})

    @unittest.skipUnless(sys.platform == 'linux', 'Linux Unix socket path regression')
    def test_disposable_editor_directory_ignores_long_inherited_temp_root(self):
        runner_spec=importlib.util.spec_from_file_location('e2eRunner',Path(__file__).with_name('run.py'))
        runner=importlib.util.module_from_spec(runner_spec)
        with patch.dict(sys.modules,{'prepareContext':prepare}): runner_spec.loader.exec_module(runner)
        with tempfile.TemporaryDirectory() as tmp:
            long_root=Path(tmp)/('long-inherited-temp-'*8); long_root.mkdir()
            with patch.object(tempfile,'tempdir',str(long_root)):
                with runner.disposable_directory(False) as directory:
                    self.assertLess(len(os.fsencode(str(Path(directory)/'r/vscode-12345678-1.14-main.sock'))),108)
                    self.assertEqual(Path(directory).stat().st_mode & 0o777,0o700)
                self.assertFalse(Path(directory).exists())

    def scoped_fixture(self, root):
        generation=root/'prepared-generation'; generation.mkdir()
        project=str(root/'Common.Domain.fsproj')
        model={'completeness':'exact','inputHashes':[], 'projects':[{'path':project,'files':[],
            'targetFramework':'net10.0','configuration':'Debug','membershipReusable':True,
            'environmentCertificate':{'version':4,'contract':'dotnet-msbuild-observed-v4','inputs':[]}}]}
        child=generation/'builtins.fnmeta'; child.write_bytes(b'validated-native-child')
        (generation/'builtins.json').write_text(json.dumps({'schemaVersion':4,'importContextVersion':1,
            'completeness':'partial','unknownDomains':[{'coverage':dict.fromkeys(['namespaceExports','autoOpenExports','nestedTypes','members'],'unknown')}]}))
        (generation/'projects.json').write_text(json.dumps(model))
        index={'schemaVersion':1,'kind':'project-import-environments','contextVersion':1,
            'evaluatedModel':{'path':str(generation/'projects.json'),'sha256':prepare.digest(generation/'projects.json')},
            'contexts':[{'projectPath':project,'targetFramework':'net10.0','configuration':'Debug',
                'environmentPath':'builtins.fnmeta','environmentSha256':prepare.digest(child)}]}
        (generation/'project-environments.json').write_text(json.dumps(index))
        (generation/'settings.json').write_text(json.dumps({'fsharpNavigator.mode':'indexed',
            'fsharpNavigator.evaluatedModelPath':str(generation/'projects.json'),
            'fsharpNavigator.builtinEnvironmentPath':str(generation/'project-environments.json')}))
        return generation, [project], {'validated':True,'contexts':1}

    def test_scoped_rejects_stale_escaped_incomplete_or_forged_generation(self):
        def change_json(generation, filename, mutate):
            file=generation/filename; data=json.loads(file.read_text()); mutate(data); file.write_text(json.dumps(data))
        controls=[
            ('model hash', lambda g: change_json(g,'project-environments.json',lambda d:d['evaluatedModel'].update(sha256='stale'))),
            ('project coverage', lambda g: change_json(g,'project-environments.json',lambda d:d['contexts'][0].update(projectPath='/other.fsproj'))),
            ('variant', lambda g: change_json(g,'project-environments.json',lambda d:d['contexts'][0].update(configuration='Release'))),
            ('child digest', lambda g: (g/'builtins.fnmeta').write_bytes(b'changed')),
            ('parent traversal', lambda g: change_json(g,'project-environments.json',lambda d:d['contexts'][0].update(environmentPath='../builtins.fnmeta'))),
            ('absolute child', lambda g: change_json(g,'project-environments.json',lambda d:d['contexts'][0].update(environmentPath=str(g/'builtins.fnmeta')))),
            ('missing source', lambda g: (g/'builtins.json').unlink()),
            ('schema3', lambda g: change_json(g,'builtins.json',lambda d:d.update(schemaVersion=3))),
            ('provider narrowed', lambda g: change_json(g,'builtins.json',lambda d:d['unknownDomains'][0]['coverage'].update(members='exact'))),
            ('unknown labelled exact', lambda g: change_json(g,'builtins.json',lambda d:d.update(completeness='exact'))),
            ('empty unknown domains', lambda g: change_json(g,'builtins.json',lambda d:d.update(unknownDomains=[]))),
            ('fallback setting', lambda g: change_json(g,'settings.json',lambda d:d.update({'fsharpNavigator.mode':'semantic'}))),
            ('uncertified catalog', lambda g: (g/'libraries.json').write_text('{}')),
        ]
        for name, mutate in controls:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as tmp:
                generation, projects, receipt=self.scoped_fixture(Path(tmp))
                mutate(generation)
                with self.assertRaises(AssertionError): prepare.validate_scoped_generation(generation,projects,receipt)
        for receipt in [None, {}, {'validated':True,'contexts':0}, {'validated':1,'contexts':1}, {'validated':True,'contexts':True}, {'validated':True,'contexts':1,'extra':True}]:
            with self.subTest(receipt=receipt), tempfile.TemporaryDirectory() as tmp:
                generation, projects, _=self.scoped_fixture(Path(tmp))
                with self.assertRaisesRegex(AssertionError,'Native validation receipt'):
                    prepare.validate_scoped_generation(generation,projects,receipt)
        with tempfile.TemporaryDirectory() as tmp:
            generation, projects, receipt=self.scoped_fixture(Path(tmp))
            source=generation/'builtins.json'; outside=Path(tmp)/'outside.json'; source.rename(outside); source.symlink_to(outside)
            with self.assertRaisesRegex(AssertionError,'escapes generation'):
                prepare.validate_scoped_generation(generation,projects,receipt)

    def test_fresh_descriptor_has_no_old_context_or_selector_restoration(self):
        descriptor={'settings':{},'hashes':{}}
        prepare.validate_descriptor(descriptor,{'assetPins':{}},True)
        for changed in [{'settings':{'evaluatedModelPath':'old'}}, {'environment':{'LANG':'old'}}]:
            with self.assertRaises(AssertionError): prepare.validate_descriptor({**descriptor,**changed},{'assetPins':{}},True)
        with self.assertRaises(AssertionError): prepare.validate_descriptor(descriptor,{'assetPins':{}},False)

    def test_prepare_wires_scoped_native_validation_and_preserves_last_valid_on_failure(self):
        for failure in [None, 'receipt', 'stale input', 'selector']:
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as tmp:
                root=Path(tmp); output=root/'output'; output.mkdir()
                cli=root/'cli/bin/run'; cli.parent.mkdir(parents=True); cli.write_text('reviewed CLI')
                helper=root/'helper/FSharpNavigator.Semantic.dll'; helper.parent.mkdir(); helper.write_bytes(b'frozen')
                manifest=root/'helper-hashes.json'; manifest.write_text(json.dumps({helper.name:prepare.digest(helper)}))
                native=root/'native'; native.write_bytes(b'packaged')
                request=root/'spec.json'
                request.write_text(json.dumps({'schemaVersion':1,'kind':'explicit-project-editor-preparation',
                    'nativeSha256':prepare.digest(native),'producerCli':str(cli),'producerCliSha256':prepare.digest(cli),
                    'helper':str(helper),'helperManifest':str(manifest),'helperManifestSha256':prepare.digest(manifest),
                    'sourceRepository':str(root),'evaluationRoot':str(output),'expectedProjects':[str(output/'Common.Domain.fsproj')],'allowedGeneratedPaths':[]}))
                descriptor={'root':str(root),'settings':{'lastValid':'unchanged'},'hashes':{},'directories':[],'missingPaths':[]}
                original=copy.deepcopy(descriptor)
                env={'FN_DEVENV':'1','LANG':'current','TEMP':tmp,'TMP':tmp,'TMPDIR':tmp,'FSHARP_NAVIGATOR_TMPDIR':tmp}
                calls=[]
                def command(argv, received_env, log, measurement, timeout=360):
                    self.assertIs(received_env,env); calls.append(argv)
                    if argv[0]==str(cli):
                        self.assertIn('--project-contexts',argv); self.assertNotIn('--assembly',argv)
                        generation,_,_=self.scoped_fixture(output)
                        model_path=generation/'projects.json'; model=json.loads(model_path.read_text())
                        if failure=='stale input': model['inputHashes']=[{'path':str(native),'sha256':'stale'}]
                        if failure=='selector': model['projects'][0]['environmentCertificate']['inputs']=[{'name':'LANG','sha256':'stale'}]
                        model_path.write_text(json.dumps(model))
                        index_path=generation/'project-environments.json'; index=json.loads(index_path.read_text())
                        index['evaluatedModel']['sha256']=prepare.digest(model_path); index_path.write_text(json.dumps(index))
                    else:
                        self.assertEqual(argv,[str(native),'metadata','validate-environments',str(output/'prepared-generation/project-environments.json')])
                        log.write(json.dumps({'validated':failure!='receipt','contexts':1}))
                # Snapshot the external repository, not the separate generated test output.
                with patch.object(prepare,'bounded_command',side_effect=command), patch.object(prepare,'snapshot',return_value={'protected':{},'generated':{}}):
                    if failure:
                        with self.assertRaises(AssertionError): prepare.prepare(request,descriptor,native,prepare.digest(native),env,output,{})
                        self.assertEqual(descriptor,original)
                        self.assertFalse((output/'prepared-descriptor-generated.json').exists())
                    else:
                        prepare.prepare(request,descriptor,native,prepare.digest(native),env,output,{})
                        self.assertEqual(len(calls),2)
                        self.assertEqual(set(descriptor['settings']),{'evaluatedModelPath','builtinEnvironmentPath'})
                        self.assertTrue((output/'prepared-descriptor-generated.json').is_file())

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

    def test_scoped_project_environment_contract_requires_native_receipt_without_catalog(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp); generation=root/'prepared-generation';generation.mkdir()
            child=generation/'builtins.fnmeta';child.write_bytes(b'validated-native-child')
            (generation/'projects.json').write_text(json.dumps({'completeness':'exact','projects':[{'path':str(root/'Common.Domain.fsproj'),'targetFramework':'net10.0','configuration':'Debug','membershipReusable':True,'environmentCertificate':{'version':4}}]}))
            (generation/'builtins.json').write_text(json.dumps({'schemaVersion':4,'importContextVersion':1,'completeness':'partial','unknownDomains':[{'coverage':dict.fromkeys(['namespaceExports','autoOpenExports','nestedTypes','members'],'unknown')}]}))
            index={"schemaVersion":1,"kind":"project-import-environments","contextVersion":1,
                   "evaluatedModel":{"path":str(generation/'projects.json'),"sha256":prepare.digest(generation/'projects.json')},
                   "contexts":[{"projectPath":str(root/'Common.Domain.fsproj'),"targetFramework":"net10.0","configuration":"Debug","environmentPath":"builtins.fnmeta","environmentSha256":prepare.digest(child)}]}
            (generation/'project-environments.json').write_text(json.dumps(index))
            settings={"fsharpNavigator.mode":"indexed","fsharpNavigator.evaluatedModelPath":str(generation/'projects.json'),"fsharpNavigator.builtinEnvironmentPath":str(generation/'project-environments.json')}
            (generation/'settings.json').write_text(json.dumps(settings))
            receipt={"validated":True,"contexts":1}
            self.assertTrue(prepare.validate_scoped_generation(generation, [str(root/'Common.Domain.fsproj')], receipt))
            self.assertNotIn('fsharpNavigator.libraryCatalogPath', settings)
            with self.assertRaisesRegex(AssertionError,'Native validation receipt'):
                prepare.validate_scoped_generation(generation,[str(root/'Common.Domain.fsproj')],{"validated":False,"contexts":0})
            with self.assertRaisesRegex(AssertionError,'legacy catalog'):
                wrong=dict(settings);wrong['fsharpNavigator.libraryCatalogPath']=str(generation/'libraries.fnmeta')
                prepare.validate_scoped_generation(generation,[str(root/'Common.Domain.fsproj')],receipt,settings_override=wrong)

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
