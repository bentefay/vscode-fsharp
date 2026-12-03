# Scoped provider inventory and native validation job

The ordinary complete environment remains schema 2. A provider-bearing export
uses schema 3, `environmentCoverageVersion: 1`,
`certificateScope: "scoped-external-declaration-inventory-v1"` and
`completeness: "partial"`. Its type/scope/term markers begin with `known-`, and
`unknownDomains` contains 1–256 rows. Each row retains its selected assembly's
absolute path, name and full identity, observed provider root and namespace,
`reason: "type-provider"`, and these explicitly unknown domains:

```json
{
  "namespaceExports": "unknown",
  "autoOpenExports": "unknown",
  "nestedTypes": "unknown",
  "members": "unknown"
}
```

Observed provider namespaces are provenance, not a closed export boundary.
Provider members and nested entities are not traversed. Unresolved declarations
and generated-provider assemblies remain unsupported. All selected external
assemblies remain live hashed dependencies; provider assemblies are not removed.
The compact response and native prepared header preserve this coverage contract.
The CLI requires native validation before publishing scoped settings.
The shared-import experiment remains complete-only: both its producer and CLI
reject a partial inventory, including an older helper's misleading exact job
receipt. It publishes no accepted binary generation or editor settings for that
case; use ordinary scoped preparation with native validation instead.

`builtins::Environment` exposes `has_unknown_provider_domains()` and
`unknown_provider_domains()`. `known_type_names`, `known_scope_names` and
`known_term_names` return positive known rows; an empty vector is **not** a proof
of absence. The legacy `type_names`, `scope_names`, `term_names`, unique builtin
and `assembly_auto_opens` APIs return unknown for this partial envelope. A source
resolver may consume positive rows only under an independent precedence proof.
Unknown namespace/AutoOpen exposure cannot authorize a negative lookup or a
complete public reference set.

Actual Common.Domain preparation with selected NodaTime catalog succeeds under
this contract. Its environment visits 7,560 entities and records six FSharp.Data
roots: JsonProvider, XmlProvider, CsvProvider, WorldBankData,
WorldBankDataProvider and HtmlProvider. This artifact/import milestone is not a
claim that Calls navigation or reverse consumer closure is working.

## Native hydration API

`project::preparation::ValidationJob::start(root, model_path)` reads an existing
evaluated artifact on native threads. It starts no helper, build or restore.
There are at most four concurrent jobs per process, at most 64 MiB of model JSON
per job, a 30-second cancellation deadline and the existing 128 retained digest
descriptors. `poll()` yields `None` while pending, an error on failure, or a
`ValidatedModel` exactly once. `cancel()` and dropping the job cancel its work;
`elapsed_micros()` reports elapsed preparation time.

`ValidatedModel::revalidate()` returns `(Model, Metrics)` only after replaying
the original validator and model JSON fingerprint on the publication thread.
Every file is reopened and matched against its retained descriptor identity;
environment, membership, missing files, directories and raw links are still
checked. Nothing is trusted merely because a background thread finished.
Largest digest entries are retained first within the existing descriptor cap;
no content or foreground limit is enlarged. Metrics separate background and
publication elapsed time, actual bytes hashed, requested bytes and cache hits.

The Workspace owner must keep the foreground pending until publication succeeds,
wire idle polling/readiness/continuation, cancel jobs on close/model replacement,
and retain ordinary invalidation after adoption. This module alone does not add
those hooks or imply source-index readiness means context readiness.

Indexed provider requests now start that validation job on the first contextual
query. The existing scanning continuation remains pending while idle work polls
the job, revalidates publication under the unchanged foreground allowance, and
then indexes the accepted model. Shutdown, workspace disposal, mode reset and
explicit model replacement cancel an outstanding job. Failed preparation becomes
a labelled limited state rather than an endless continuation. Evaluated manifest
replacement is also a watched context input after adoption. Explicit tree/index
operations retain their synchronous path and supersede a pending lazy job.

This hydration does not make the partial environment complete. A later imported
namespace with unknown provider exposure can still shadow an earlier source
type. The resolver reports that negative-lookup blocker and preserves incomplete
candidates. A globally qualified, positively resolved source declaration remains
eligible independently; it does not establish complete public references.

Run the actual model test in the same CLI environment as preparation:

```sh
FSHARP_CONTEXT_ROOT=/path/to/project \
FSHARP_CONTEXT_MODEL=/private/generation/projects.json \
cli/bin/run test context-validation
```

This builds the native test executable and invokes it directly. Cargo's normal
test launcher injects `LD_LIBRARY_PATH`; that correctly fails a real project's
environment certificate and is not a reason to weaken the guard. For actual
Common.Domain, a debug job hashed 314,466,890 bytes in 2.192 seconds; publication
hashed 32,151 bytes in 16.015 ms under the unchanged foreground budget, retaining
128 descriptors. This is validation cost, not navigation timing.
