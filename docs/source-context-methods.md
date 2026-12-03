# Source project ownership and instance calls

Source-owner selection and context completeness use the same F# project graph.
The explicit evaluator follows `.fsproj` references and retains other project
references as assembly metadata inputs. An unrepresented metadata project must
not terminate a search for a represented F# source owner. Missing F# projects,
duplicate project variants and multiple reachable owners still prevent exact
selection. This boundary says nothing about foreign namespace, AutoOpen or
member exports; their existing metadata coverage and freshness checks remain.

The indexed method path distinguishes a bound receiver value from a static type
qualifier. A bound value cannot fall through to a same-spelled type. Instance
calls require a positively resolved source class owner, no generic owner or
unresolved base, an ordinary supported member family, public accessibility and
matching argument/parameter identities. The current argument envelope is one
literal string or unsuffixed int32 with a closed primitive abbreviation/type
inventory. A single member name does not establish applicability: an inapplicable
instance member can leave extension lookup relevant. Unknown arguments,
shadowed primitive annotations, unsupported competing overloads and inaccessible
members refuse. Existing static-call behavior retains its separate contract.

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
