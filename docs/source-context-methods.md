# Source project ownership and instance calls

Source-owner selection, visible files, query domains and context completeness
use the same compiler-reference closure of the F# project graph.
The explicit evaluator follows `.fsproj` references and retains other project
references as assembly metadata inputs. An unrepresented metadata project must
not terminate a search for a represented F# source owner. Missing F# projects,
duplicate project variants and multiple reachable owners still prevent exact
selection. This boundary says nothing about foreign namespace, AutoOpen or
member exports; their existing metadata coverage and freshness checks remain.

Evaluated ownership version 1 records each represented project's exact output
paths and each project-reference edge's selected assembly paths. Only a unique,
reachable represented source owner can exclude an image from metadata coverage.
The selected reference set must match the compiler arguments, and an external
edge needs explicit selected-image provenance and live binary fingerprints.
Legacy workspace flags, omitted edges, conflicting owners, unknown versions,
and uncovered selected images do not certify absence of foreign exports.
An inventory row marked source-owned cannot cover an external reference even
when its separate workspace exclusion list omits that row. This coverage guard
is independent of traversal through foreign edges to represented source owners.
An evaluation/build dependency alone cannot expose source declarations. Each
traversed version 1 edge must name selected compiler reference paths, and a
represented owner's paths must match its evaluated outputs. This does not
require those source-owned DLLs to exist. Evaluated `referenceOutputAssembly`
false with no selected images excludes a build-only edge; true needs selected
image provenance. Missing, null or inconsistent relevance remains unknown,
including an empty row with true relevance. This does not claim that external
navigation through the remaining imports is implemented. Raw project-reference
attributes or child metadata make raw discovery inexact because this preview
does not evaluate their compiler-visibility effects.
Legacy evaluated project edges also remain unknown: they cannot bypass the
compiler-edge requirement merely by omitting the ownership version. The linked
source fixture records both owners' selected outputs and preserves ambiguity
when both compiler-relevant instances are reachable.
Raw discovery and evaluated loading set a typed, non-deserializable model
origin, which also participates in proof-cache identity. Artifact strings cannot
select the raw route. Raw XML cannot certify cross-project compiler visibility
under unobserved ambient/imported build inputs, even when its explicit source
list is known; cross-project exact lookup requires evaluated version 1 evidence.
Current-document lexical definitions and closed local reference sets remain
available. Public parameter references with an unknown signature domain remain
labelled incomplete, even when their document occurrences are known.
Dependency reachability establishes output ownership, not lexical visibility.
The caller's own effective compiler reference vector filters that graph: if A
selects B and B selects C, C is visible to A only when A also selects C's image.
A query in B uses B's own vector. The transitive-edge regression preserves the
wrong C target, the root-selected positive and dirty/restart checks separately.

The indexed method path distinguishes a bound receiver value from a static type
qualifier. A bound value cannot fall through to a same-spelled type. Instance
calls require a positively resolved source class owner, no generic owner or
unresolved base, an ordinary supported member family, a public member on an
accessible owner and
matching argument/parameter identities. The current argument envelope is one
literal string or unsuffixed int32 with a closed primitive abbreviation/type
inventory. A single member name does not establish applicability: an inapplicable
instance member can leave extension lookup relevant. Unknown arguments,
shadowed primitive annotations, unsupported competing overloads and inaccessible
members refuse. Existing static-call behavior retains its separate contract.
Member accessibility is recorded separately from the enclosing type's
accessibility: a public member of a private type is usable where that type is
accessible. A genuinely private member and an owner outside its private scope
still refuse.

These are indexed definitions, not a new document-only inference fallback.
Reference-domain completeness remains a separate obligation. In particular,
this change supplies no proof that a public member's reference set is complete,
and it does not narrow unknown provider exports.

`cli/bin/run test source-context` checks an authored cross-file target across
metadata project edges in both reference orders and retains the missing-F#
control. The existing linked-source and duplicate-variant controls remain in
normal checks. `cli/bin/run test method-applicability` checks typed formals,
constructor-captured receivers, computation-expression bodies, wrong/unknown
arguments and calls inside explicit interface implementations. Controls cover
primitive shadowing, accessibility, inheritance, unsupported overloads,
current unsaved versions, shifted target ranges, stale versions, close and restart.
Actual project adoption and editor navigation require their separate packaged
source gates; generic fixture success does not establish application coverage.
`cli/bin/run test foreign-coverage` checks the authored wrong-earlier-type
regression, intrinsic-annotation uncertainty, unique reachable source ownership,
explicit edge and compiler selection, selected-image fingerprints and inventory
exclusions across clean, dirty, stale and restart states. Foreign-type and
intrinsic-shadow controls are refusal obligations, not successful navigation.

Foreground-limit refusals include `foregroundWork`: request-local charged
entries, source reads/bytes, parses and certificate reads/visits, their unchanged
limits, and `exhaustedBy`. Charges include the work refused at a boundary; they
are not completed I/O, timing or RSS measurements. This separates source proof
preparation from project-certificate validation when an indexed workspace is
ready but a requested binding still cannot be completed within its allowance.
The existing candidate-limit regressions preserve authored target ranges and
incomplete labels while checking the source-byte exhaustion evidence.

An unavailable contextual parse may be reused within the current request under
the existing two-MiB request-cache allowance, with at most64 entries and64KiB
per refusal. It remains unsupported syntax with its original reasons, never an
empty export certificate or persisted summary. Source/overlay updates revoke
the memo, project instances have distinct keys, and cancellation still precedes
lookup. A new request retries independently, because parser time or allocation
pressure may differ. `cli/bin/run test analysis-refusal` preserves the original
duplicate-read failure and verifies edit recovery, instance separation and
restart without lifting the read/parse budgets.

Project-specific import inventories use an explicit `project-import-environments`
index bound to the adopted evaluated model's path and SHA-256. Each project and
selected framework/configuration has exactly one contained native `.fnmeta`
child with its own digest. The child's ordered effective compiler references and
source exclusions must match that project; identities and live external images
remain independently checked. A linked source uses its selected compilation's
imports, including when an annotation is read from another source owner. A
legacy combined inventory is refused when projects select different external
bindings. Neither path closes unknown provider domains or public references.

At most eight prepared children stay loaded, and a context used by an in-flight
proof cannot be evicted to admit a ninth. Cached answers record every consulted
project context and replay their applicability before reuse. Explicit
`metadata validate-environments` validates up to256 contexts for preparation;
it retains detached freshness witnesses for evicted children, rechecks the
model, and publishes only a validation receipt. This receipt is not a runtime
navigation certificate. Scoped rendered catalogs are not yet certified and
remain unavailable. These bounds describe retained state, not a native RSS cap.

Explicit project evaluation now uses the same staged adoption path as raw and
prepared models. Watcher setup and validation precede model publication;
adoption clears project source contexts, linked-instance contexts, namespace
and type proofs, import selection and durable answers together. A failed
validation or prepublication cancellation preserves the previous model.
Acknowledged dirty buffers and independent document-only proofs retain their
own version/hash guards. The authored Debug/Release regression first returned
the Debug declaration after switching to Release; it now checks both directions,
repeated evaluation, shifted unsaved declarations, failed validation and
cancellation without an implicit helper launch during navigation.

The scoped linked-source fixture checks distinct A/B/A import selections,
dirty/close/restart targets, cached-child replacement, missing selected images,
model/variant mismatches, duplicate/missing contexts, swapped child bindings,
path traversal and order independence. Initial unadopted results and rejection
controls remain incomplete results, not successful navigation observations.
Actual source adoption, the full construct/reference matrix and packaged editor
behavior require separate validation under the exact preparation environment.

Adoption also resets background source-index order and counts. A completed old
queue cannot certify newly selected files as indexed. Open buffers keep their
name postings even while excluded from a model, so reintroducing a dirty file
cannot turn its missing index row into export absence. The regression includes
an include/exclude/include sequence where a later dirty type must shadow an
earlier saved type, a failed evaluation that keeps the prior target, stale
version rejection and save/close transitions. The separate membership regression
checks two-to-three-to-two source transitions and the newly included binder.

For both legacy and versioned metadata applicability, the ordered effective
reference vector is derived from the actual compiler arguments. Relative paths
are normalized against the project directory; repeated normalized paths keep
their first occurrence. The model vector must match that sequence and its
binding rows must cover exactly those paths. Distinct paths are not collapsed
by assembly identity. Reordered copied fields, omitted arguments and different
compiler/binding selections are rejection controls, not navigation successes.
