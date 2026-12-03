# Foreign project metadata: producer correction and remaining coverage blocker

The old evaluated model treated every project-reference DLL as source-owned.
Actual Common.Application.Tests preparation omitted C# Common.ErxService and
Common.HealthIdentifierService declarations and binary witnesses from the
metadata environment even though neither C# source project was represented.
Native source traversal could skip these nodes; the native ownership and
negative-precedence correction is owned by the source worker separately.

`e49b8e9` preserves the authored failing producer oracle before the fix.
`foreign-project-coverage-before/report.json` has 17 observations, 15 failures:
the actual implementation/reference images were marked workspace-owned,
unwitnessed, and absent from the positive type inventory. The oracle reads
existing artifacts and binaries; it starts no helper and compiles no source.

## Producer contract

The evaluated workspace now carries `assemblyOwnershipVersion: 1`.
Each successfully represented F# project carries `sourceAssemblyPaths`, read
directly from its evaluated TargetPath and TargetRefPath. Ownership is finalized
after graph discovery: only those represented outputs may be source-owned.
Unrepresented project outputs remain external and become project-input byte
witnesses, including missing-state witnesses. Source-backed F# output bytes
remain unnecessary for ordinary source identity.

`assemblyReferences` and `referenceBindings` now describe explicit `-r:` and
`--reference:` compiler arguments. ReferencePath plus
ReferencePathWithRefAssemblies previously combined implementation and reference
images with equal identities but different bytes. The intermediate v1 generation
exposed this: the expanded 26-observation oracle failed six selected-path/order
checks. It is preserved in `foreign-project-effective-before/report.json`.
No equivalence is inferred from assembly identity or filename.

Each project also carries `projectReferenceBindings` rows
`{projectPath, assemblyPaths, referenceOutputAssembly}`. The nullable boolean
comes only from post-Compile `ProjectReferenceWithConfiguration` metadata,
including MSBuild's evaluated default. A false value with no selected images
excludes a build-only edge. True requires selected images; false with images,
missing/null relevance or ambiguous configured metadata remains unknown.
Selected images are linked only through explicit
MSBuildSourceProjectFile / ProjectReferenceOriginalItemSpec /
OriginalProjectReferenceItemSpec metadata. Missing or conflicting provenance
produces an empty row, representing unknown coverage. A private, already-built
C# fixture evaluated without source compilation proves its edge maps to the
selected `obj/Debug/net10.0/ref/C.dll`; evidence is
`foreign-project-edge-fixture.json`. The actual v2 generation predates this
field, so its missing-edge regression is preserved separately in
`foreign-project-edge-before/report.json`. Actual final edge qualification is
pending the next exclusive Cosmos slot.

CLI export requires versioned ownership, consistent source outputs, unique
owners, complete edge rows, selected images and matching edge/source owners.
An included edge without a proven image refuses export. After metadata
import, every external selected path and identity must have an external
selected binding and a byte witness; duplicate or missing coverage refuses
preparation. No settings are emitted for that failed generation, and prior
generations are left intact. Rust must independently enforce these relationships
before navigation; CLI checks do not establish native acceptance.

The normal preparation tests cover legacy manifests, ownership mismatch,
missing images, foreign export selection, omitted edge fields/rows, spoofed
projects/images, empty edges, duplicate rows/owners, foreign images falsely
claimed as source, and positive inventories with absent/incorrect selected
coverage. Twelve tests pass, including missing/null relevance, false-with-image
and build-only controls. The nine evaluated private relevance cases now all
pass in `project-reference-relevance-after/report.json`; the preserved baseline
has eight failures. DLL/PDB hashes are unchanged, and no source compilation or
restore was used. The native worker
owns the First.Tag / later Foreign.Tag precedence regression and native schema
consumption; those results are not claimed here.

## Actual and private-copy evidence

The actual v2 Tests generation has five F# projects and 206 source files.
Its focused 18-observation producer oracle passes: the compiler-selected C#
reference images are external, hashed in project and metadata inputs, and
selected inventories include 57 Common.ErxService types and 133
Common.HealthIdentifierService types. These positive inventories do not prove
complete environment coverage. Before/after Cosmos protected/generated audits
are identical; the original historical 67 generated differences do not increase.
No source, project, assets, configuration or Cosmos DLL was mutated.

The v2 helper is frozen at SHA-256
`a24e178b318ff64f60626d326b39f716221bf6328c1ac8a20bef489ff60ee5ae` in
`foreign-project-helper-v2/`. The final per-edge helper is separately frozen at
`3a8384573afd143295ca47b811c21b63c119d9c89b0988a867622dd51cc03c3f` in
`foreign-project-helper-v3/`; each directory has its own complete hash manifest.
All evidence paths in this document are under `.cache/context-qualification/`.

`cli/bin/run test foreign-project-staleness` copies only the two actual selected
C# images to a fresh private directory, exports a real metadata environment
against those copies, and imports it with Rust in separate processes. All 14
observations pass: positive binary witnesses, fresh and independent-process
imports, changed/missing rejection twice per image, and restored acceptance.
The originals are hashed before and after and remain unchanged. These are
native artifact-import controls, not editor/navigation restart acceptance.
No source compilation or real-provider execution occurs.

Actual v2 preparation costs are retained per phase in
`foreign-project-metrics-v2.json`: evaluation 12.790 seconds / 316,223,488 sampled
peak owned-tree RSS bytes; three catalog batches 2.356, 2.121 and 2.137 seconds;
environment import 29.361 seconds / 1,508,872,192 sampled peak bytes; native
catalog and environment preparation 0.322 and 1.029 seconds. Private-copy
staleness operations total 39.252 seconds. These exclude the CLI/editor and
are sampled process-tree observations, not hard memory limits.

The existing native context publication gate accepts the v2 project snapshot
with 2.147 seconds background preparation and 58.328 ms foreground replay,
366 file-state checks, 107,272 hashed bytes and 128 retained digests. This tests
the project freshness path, not complete metadata or navigation. Real-native
adapter checks pass 60/60 and all three pinned corpus gates pass; the final
combined native integration/editor gate remains separate.

## Required whole-environment failure remains

The subsequent whole-reference oracle finds 16 compiler-selected package paths
absent from the combined metadata environment. The workspace-wide FCS import
chooses Microsoft.AspNetCore.App.Ref 10.0.15 images instead of some projects'
Microsoft.Extensions.* NuGet 10.0.0 implementation images. All 16 pairs have
different SHA-256 hashes; equal assembly identity does not authorize aliasing.
`foreign-project-uncovered-images.json` records every required/selected path,
identity and hash, and `foreign-project-whole-coverage-before/report.json`
preserves the required failure alongside the not-yet-present edge rows.

For example, required Configuration.Abstractions has SHA-256
`5def68e1c7d9c1fcf56153bb669e00d84c1ae17b35fb09c5a8ccf93e9b934d3e`,
whereas the selected ASP.NET reference image has
`bea396377f71e5ad6a73209d276a2fa4c17049325767db6a86e76b9ba78a946c`.
The stricter CLI refuses this uncovered context. The existing v2 settings were
generated before that final refusal check and are intermediate evidence only;
they must not be described as a complete or approved native context.

Complete acceptance needs project-specific imported environments with native
applicability, or a separately proved merge that preserves each selected image
and context. Positive C# rows and input hashes alone cannot establish negative
exposure knowledge for other project bindings. Until that work is qualified,
the whole Tests environment remains unknown/refused. No Web driver or editor
Prepare action is implemented: coordinator instructions freeze those tasks
while this correctness issue is resolved.
