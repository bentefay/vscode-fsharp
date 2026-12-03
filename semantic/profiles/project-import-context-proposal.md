# Project-specific import environments: interface proposal for review

Status: producer implemented; native integration and actual scoped publication
remain qualification gates. This follows the separable
ownership/per-edge correction in `3ca1bcc`. Current union coverage remains a
required failure. No Web driver, editor action, provider execution, source
compilation or Cosmos mutation is part of this proposal.

## Scope and format

Prepare should import metadata separately for each evaluated project variant,
using its ordered effective compiler reference paths. It must not concatenate
different projects' reference sets into one FCS import. Existing one-shot
metadata export is retained; Rust chooses applicable prepared facts at query
time. No query-time helper or implicit semantic fallback is introduced.

Keep the editor setting `builtinEnvironmentPath`, but let it point to a bounded
new JSON index. Proposed shape:

```json
{
  "schemaVersion": 1,
  "kind": "project-import-environments",
  "contextVersion": 1,
  "evaluatedModel": {"path": "/generation/projects.json", "sha256": "..."},
  "contexts": [
    {
      "projectPath": "/repo/P.fsproj",
      "targetFramework": "net10.0",
      "configuration": "Debug",
      "environmentPath": "contexts/0000/builtins.fnmeta",
      "environmentSha256": "..."
    }
  ]
}
```

The exact evaluated-model byte digest binds source order, compiler arguments,
membership/environment witnesses, reference selection, output ownership and
edge bindings together. The project path/TFM/configuration tuple must identify
exactly one node in that model. Missing, duplicate, mismatched or unknown rows
refuse scoped coverage; raw discovery has no matching certified generation.
Environment paths are relative to the generation and use the existing native
prepared-file containment/link/input guards. The index introduces no semantic
facts or authority independent of the model and child certificates.

Propose child environment schema **4**, preserving factsVersion 2 and the
existing reviewed producer/runtime contract, plus `importContextVersion: 1`
and an `importContext` object with exact fields `requestedReferencePaths`
(ordered), `sourceExcludedAssemblyPaths` (explicit canonical set) and
`requestedNames` (the actual selection, including defaults). Native
schema 4 validation preserves the current exact/partial declaration inventories
and unknownDomains rules; it must not treat a partial provider domain as absent.
Old native readers reject the new index/schema instead of interpreting a
project-specific child as a workspace-wide inventory. This schema choice and
its prepared-header representation require agreement with the native worker.

Every external effective path must be requested, selected with the expected
identity, and byte-witnessed. The import cannot add unrelated project reference
paths merely because their identities match. Existing algorithm-provided
framework defaults remain governed by the reviewed metadata producer contract;
they do not authorize arbitrary extra request paths. Present represented source
images may be available to dependency binding while excluded from exported
declarations; missing represented images remain source-owned only under the
versioned native ownership proof. Foreign missing images are unknown/refused.

Reuse within one generation is allowed only when ordered requested paths,
their captured input bytes, source exclusions, requested names and producer
contract inputs are identical. The helper already captures the import snapshot;
reuse must compare that snapshot rather than a simple assembly name/version.
The first implementation can use one process per unique import context and
skip reuse entirely. Cross-generation reuse is not required for initial proof.

## Native applicability requirements

1. Resolve the requesting evaluated project/variant before consulting imported
   inventories. There is no default-first-context behavior. A linked source
   opened under two different project contexts must not share proof state.
2. Validate the index/model generation binding and the selected child import
   request against that project's actual effective references and reachable
   source ownership. Coverage of a subset is insufficient, and a superset of
   unrelated requests must not widen the visible declaration environment.
3. Cache loaded environments/proofs by project context plus certified generation
   and child identity. Existing workspace-wide `builtins_used` state cannot
   authorize a later request in another context. Keep caches bounded and
   cancellation/dirty/restart checks intact.
4. When analysis moves into an F# dependency's source, use that source owner's
   evaluated context for its imports; retain the requesting context for the
   caller. Do not silently reuse the caller's different dependency selection.
5. An unrepresented edge requires the exact per-edge images to be selected,
   external and fresh in the applicable child. Missing/ambiguous provenance or
   unsupported coverage remains unknown. Preserve the authored First.Tag /
   later Foreign.Tag refusal regression independently of provider-domain gates.
6. A catalog generated against an incompatible reference context must not be
   used just because its assembly identity matches. Initial scope may retain
   existing catalogs only where their selected dependency facts are applicable
   to the active context; otherwise refuse catalog results. If native catalog
   applicability cannot establish this, the same index must include per-context
   catalog paths before complete external-definition/hover acceptance. Do not
   hide that extension behind an environment-only pass.

Native ownership: source worker owns index/schema consumption, context selection,
proof-cache keys, source closure and regression oracles. Producer worker owns
separate one-shot imports, selection headers, index emission, bounded phases,
fresh-generation publication and producer controls. CLI/native format agreement
precedes implementation. Editor settings are written only after required native
validation succeeds; a failed context retains the last valid generation and
reports the failing project explicitly.

## Actual conflict and authored two-project regression

`foreign-project-uncovered-images.json` records 16 real conflicts. All have
different bytes. For Configuration.Abstractions, the required package image is
`microsoft.extensions.configuration.abstractions/10.0.0/lib/net10.0/` with SHA
`5def68e1c7d9c1fcf56153bb669e00d84c1ae17b35fb09c5a8ccf93e9b934d3e`;
the union-selected ASP.NET Core reference image is under
`Microsoft.AspNetCore.App.Ref/10.0.15/ref/net10.0/` with SHA
`bea396377f71e5ad6a73209d276a2fa4c17049325767db6a86e76b9ba78a946c`.
Their full assembly identity is the same. No identity alias is acceptable.

Concrete authored control without new source compilation:

- Reuse the already-built disposable 4,096-byte C.dll fixture, SHA
  `9ac034b40be791d5eb1f331743bdb20f5bb076fa5b1fe1e5e78a9063153e42a9`,
  at `consumer-membership-current/fixture/csharp/bin/Debug/net10.0/C.dll` in
  the private qualification directory. It declares FixtureClass and has no
  strong-name identity. Never mutate that seed.
- Create private A/B copies. Use PE metadata offsets, not arbitrary byte-search
  substitutions, to give them an authored namespace and distinct equal-length
  TypeDef names: `C.FixtureClass` versus `C.DifferentTag`. Produce both an
  equal-assembly-version/different-export pair and a distinct-version pair by
  changing the Assembly metadata version only in the private copy. Verify every
  resulting identity/name through the existing metadata reader/exporter before
  using it. This planned fixture construction is not yet implemented or passed.
- Give two authored project variants distinct effective paths to those images.
  Each child inventory must positively include its own type and exclude the
  other type. Preserve the current union-import coverage failure first. Native
  queries in A and B must select only their applicable inventory, including
  when the same source path is linked into both projects.
- Reverse the index rows, point A at B's child, omit a row, duplicate a row,
  change the project variant/model digest, change/remove an image, and repeat
  after native restart. Each mismatch must refuse rather than choose another
  context. Identical certified import inputs may share one child; equal
  identities or filenames with different bytes may not.
- Keep the real 16-pair Cosmos failure as a separate actual graph gate. After
  scoped preparation, require every effective image of every applicable
  consumer context, per-edge coverage, stale/dirty/restart rejection and no
  ordinary-query helpers. Positive rows alone cannot pass this gate.

The new authored fixture uses private binary metadata edits only; no build,
restore, provider execution or source-project mutation is needed. Native
First.Tag precedence controls remain independently authored by the source
worker. Required aggregate, native-adapter and corpus checks follow actual
implementation changes; unchanged suites need not be rerun while this remains
a design proposal.

## Early gates now executed

The early controls preceded scoped implementation. Evidence is retained
are now retained under `.cache/context-qualification/`:

- `foreign-image-fixture-v2/report.json`: three PE-verified private images,
  seeded from the existing unsigned C.dll and modified only at metadata-derived
  string/table offsets. Seed bytes remain unchanged; no source project was
  built or checked. The initial v1 report has the same image bytes and only
  harmless top-level F# disposal warnings, corrected in v2.
- `foreign-image-imports-before/report.json`: three separate one-shot imports
  pass the authored per-image type inventories. Both required union controls
  fail (equal identity/different exports and different version/different
  exports). This is a preserved required coverage failure, not a successful
  scoped/native test. The early control used the immutable v1 copies.
- `project-import-feasibility-v1/report.json`: separate immutable actual
  Common.Application.Tests and Common.Domain.Tests selections cover all 450
  and 254 external effective images respectively, with zero uncovered images.
  Both retain six unknown provider domains and partial completeness. The
  imports took 29.495 and 7.827 seconds, sampled owned-tree peak RSS
  1,422,016,512 and 665,833,472 bytes; neither number is a memory bound. This
  closes the 16-image union omission for these two conflicting selections,
  but does not qualify the remaining contexts, edge applicability, native
  scoped consumption or external catalogs.
- `project-reference-relevance-before/report.json`: nine evaluated private
  cases preserve eight failures before emitting evaluated
  `referenceOutputAssembly`. Cases cover default/explicit selection,
  attribute/child exclusion, property-driven true/false, empty default,
  unsupported value and conditionally omitted reference. All existing DLL/PDB
  bytes remain unchanged; the conditionally absent edge control alone passes
  before the producer correction.

Coordinator approved scoped design at `msg_0afa09860758`, conditional on the
early actual gate and native agreement. Native agreement adds the environment
digest above and exact child field names; source-owner selection and all
consulted-context freshness remain mandatory. The new edge distinction is
nullable `projectReferenceBindings.referenceOutputAssembly`: derive it from
evaluated ProjectReferenceWithConfiguration, never infer false from an empty
image row. False plus images conflicts; true without proven selected images
and missing/ambiguous values remain unknown. The relevance correction and
native controls precede scoped publication acceptance.

## Producer implementation and remaining gates

`prepare --project-contexts --native-index` evaluates a fresh generation, then
imports each project separately. `libraries environment --project-contexts
--native-index --model ... --output ...` uses an existing immutable model.
Both require schema 4 children with exact ordered effective references,
source exclusions and requested names; absent represented output paths remain
in the declared vector even when physical loading omits them. Each child is
prepared by Rust, hashed, and bound into the index. The native command
`metadata validate-environments <index>` must return
`{"validated":true,"contexts":N}` before settings are written.

The producer caps the index at 256 project variants and 1 MiB and gives the
metadata/native import phase one overall timeout. Each failed project is
recorded independently. Cancellation kills the active owned process group,
records remaining projects as unattempted, and prevents settings publication.
Existing generations are retained. No cross-context reuse is implemented.
Metrics identify each project and separate helper/native operations; sampled
owned process-tree RSS excludes the CLI/editor and is not a memory bound.

Scoped settings deliberately omit a library catalog. The report identifies
external catalog navigation as unavailable; source preparation and scoped
declaration inventories do not establish complete external definition/hover
support or public reference completeness. Editor actions and automatic folder
execution remain deferred.

`project-import-headers-before/report.json` preserves ten failures against the
old helper. `project-import-headers-after/report.json` passes all ten cases:
three divergent image inventories, an absent source image retained in the
header, and six malformed-request refusals. `project-import-scoped-cli-v2.log`
passes 18 CLI/lifecycle controls, including native rejection, model mutation,
distinct contexts and actual detached-process-tree cancellation. The native
consumer owns its independent applicability and navigation regressions.

Actual `project-context-v5/projects.json` contains five projects/206 sources,
nullable relevance, and selected represented images plus own outputs as each
project's exclusion vector. Its before/after Cosmos audit is byte-identical.
The preceding v4 union preparation exits 1 on the known package-image omission
and writes no settings; this remains a failure, not scoped acceptance. Scoped
all-project coverage, native validation and stale/restart navigation gates are
still pending at this checkpoint.
