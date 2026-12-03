# Current test-project imports

The pinned Nix SDK profile admits two exact test-package target files only
when every target in each file is absent from the observed evaluation/Compile
target trace:

| Input | SHA-256 | Forbidden executed targets |
| --- | --- | --- |
| Microsoft.CodeCoverage 18.12.0, build/netstandard2.0/Microsoft.CodeCoverage.targets | `b705fe9195883fad3cb209c6788ef071c1d8fc5d4f088ec89acce98d3955edde` | CopyTraceDataCollectorArtifacts, ExcludeTraceDataCollectorArtifactsFromWasmBundle, MsCoverageReferencedPathMaps |
| Microsoft.NET.Test.Sdk 18.12.0, build/net8.0/Microsoft.NET.Test.Sdk.targets | `698aafe94e21f817268516d5c31ba7c98b51fa868d26a5e360047d1d2f363e73` | GenerateProgramFile |

Outside their targets these files make deterministic property assignments.
The Test SDK assigns OutputType and defaults its generated-program settings;
the coverage import computes private version/path-map selection properties.
No Version.Parse/CompareTo function is generally allowed by this profile.
When active, the targets can change Compile/CompileAfter, enumerate package
files, invoke MSBuild or write mappings, so any observed execution refuses
persistent membership reuse. A missing executed-target trace also refuses.

Custom imports consuming the private coverage state, generated-program
properties or test-source items prevent qualification. This check includes
actual XML imports with unconventional file extensions. Literal
GenerateProgramFile=false assignments remain supported. The existing complete
import-byte, environment, loader, globalization and membership certificates
remain mandatory; this profile changes no native acceptance contract.

`cli/bin/run test test-project-membership` requires a fresh
`FSHARP_CONTEXT_OUTPUT` and optionally a frozen `FSHARP_CONTEXT_HELPER`.
It restores only an offline disposable SDK fixture with cleared NuGet sources,
copies the exact installed targets, and performs bounded design-time evaluation
without source compilation. It never modifies Cosmos or the package cache.
Controls cover the ordinary SDK baseline, the original imports, enabled program
generation, custom private-state consumers (including a .xml import), altered
target bytes, added Compile items, an unexecuted custom task and restoration.
The pre-change report preserves both failing positive import cases and the
passing refusals at `.cache/context-qualification/test-imports-before/report.json`.

All 13 producer controls pass in `test-imports-after-current/report.json` with
helper SHA-256 `a292efc94901c10574f18b0a917288105be6d9ac43a81d4d6026613582c8accb`.
The intermediate `test-imports-after/report.json` retains a failed .xml-consumer
control from a build that overlapped the final source edit; a subsequent
serialized rebuild and complete rerun produced the current helper and pass.
The separately frozen helper is `test-helper-frozen/FSharpNavigator.Semantic.dll`.

`cli/bin/run test test-project-staleness` takes a completed disposable model
through `FSHARP_CONTEXT_MODEL` and a fresh `FSHARP_CONTEXT_OUTPUT`. All 14 native
observations pass in `test-imports-native/report.json`: fresh and restarted
acceptance, rejection of changed bytes in each target/project/assets file in
two successive processes, and restored acceptance. Every observation records
zero helper/compiler starts. These are private fixture mutations, not changes
to Cosmos. The paths above are under `.cache/context-qualification/`.

These controls qualify project membership only. Actual consumer evaluation,
native freshness/adoption, navigation and packaged-editor behavior require
their own evidence. Common.Web remains unsupported: its Razor/CSS targets
introduce input and absence domains not covered by this test-package profile.
