# Source document navigation

Acknowledged document navigation can establish a source binding without an
evaluated project. It does not turn a discovered project into a certified
compilation or infer a public reference domain from a successful definition.

The native route has two cooperating components. `document_types.rs` walks
declarations and opens in source order, retaining separate type, value, module,
record-label and owner tables. Unknown opens invalidate visibility. Module
declaration-expression wrappers and attributed type declarations retain their
proper enclosing scope. Local union cases, companion-module functions and
qualified record labels use declaration identity, not spelling uniqueness.
The shared syntax summary supplies lexical shadowing and uncertainty facts.

`document_bindings.rs` uses that same native summary for parameters, local lets,
patterns and captures. Record member definitions require an explicit annotation
whose nominal declaration resolves in the same document. An unannotated direct
record result may use the source-ordered label environment; contextual record
arguments, record updates and annotated results do not use that rule.
Sequential `let!` and `use!` binders have an explicit continuation certificate.
Their general builder/type-inference uncertainty remains intact. Parallel CE
groups do not receive this certificate.
Global namespace containers retain their nested scopes. Private single partial
active cases use the ordered pattern environment; public recognizers retain
signature-context requirements. A module alias qualifier can identify its local
declaration even when the aliased module's exports remain unknown.

Explicit anonymous-record annotations retain their field ranges and binding
identity. Match results retain explicit branch constraints. The document owner
solver requires every branch to agree on one positively resolved nominal owner;
fresh record branches must supply that owner's complete unqualified field set.
Unknown or conflicting branches prevent the proof. Nested matches use the same
bounded rule, and repeated owner annotations are resolved once per query.
Recursive module/namespace
uncertainty remains a barrier for module values, while the document route can
discharge that specific barrier for independently scoped local binders and
explicit anonymous-record annotations.
Ordinary applications of declared nongeneric source classes identify constructor
heads. A proven local class owner can identify its public instance property when
there is no base-type or competing-member ambiguity. Member-local accessibility
is recorded separately from the enclosing type's effective visibility. This
does not establish method overload selection or complete property references.

Local operator aliases and ordinary operator functions can also carry a closed
continuation certificate from the shared syntax summary. The collector classifies
operator occurrences and refuses ambiguous rebindings, qualified uses, encoded
operator identifiers and recovered syntax. Module operator definitions retain
their separate project/signature requirements.

References require an independently closed lexical domain. Public function
formals can correspond to signature slots; ordinary same-file occurrence counts
do not certify them. Public values, types, union cases and fields retain their
project/reference-domain requirements. Definitions never seed complete sets
unless the existing single-use proof independently permits it.

Document parsing measures operation growth from its current process baseline.
Unrelated index residency must not permanently disable new document queries.
Source size, parse time, traversal work, cancellation, answer expansion and cache
bounds remain separate guards. This is not a hard process RSS limit. Small raw
candidate sources use the same baseline-independent parsing discipline, and
remain explicitly incomplete.
The shared document parse retains a 16 MiB operation-growth guard and a 100 ms
parse budget; the combined document route rejects answers over 150 ms, including
fallback and nested owner work. Rejected and cancelled attempts retain metrics.
An operation-scoped cooperative budget now also covers shared extraction and
binding scans: nested parses reuse 500,000 work units and the same 150 ms deadline.
Before recursive extraction, an iterative tree walk enforces 50,000 syntax nodes
and depth 64. Reference expansion stops immediately at its result/URI byte cap.
These checks bound accepted work and stop loops cooperatively; they are not a
hard scheduling or resident-memory guarantee.

Class constructor, instance/static local and member binders take precedence over
module values. Every class in a recursive type group has its own local lifetime.
Nominal receiver annotations retain the actual type head, including postfix
applications, separately from argument type tokens. Exception constructors enter
the ordered value environment. Unknown attribute qualification removes conflicting
older unqualified case/label exports. The two independent attributed-export
positive oracles remain known navigation gaps; their safe-refusal regressions
must not be reported as successful navigation.
`cli/bin/run test document-review-positive` explicitly runs both strict attributed
target oracles and currently fails for both. The aggregate keeps their separate
safety checks active: only the authored target or a refusal is allowed, never
the older shadowed target.

Provisional project contexts retain the existing exactness guard. Candidate
inventory now includes nominal declaration heads as well as fields and values.
Explicit owner spelling can prioritize a bounded source path search before its
cap; it cannot promote a candidate to exactness. SDK/package imports, effective
compilation membership, conditional sources, external AutoOpen exports and
public reference closure still require additional contextual evidence.

Regression tests cover authored ranges, complete lexical sets, shadowing,
source-order overrides, records, sequential computations, provisional candidate
recall and acknowledged dirty/restart behavior. Candidate-only tests explicitly
use the unversioned contextual route so improvements in the independent document
route do not remove coverage of incomplete suggestions. Engine and adapter
checks do not establish keyboard, picker or references-panel behavior; the
packaged editor gate remains separate.

The large-source investigation found clean parser trees in all five inspected
files. Whole-file syntax-error isolation therefore was not deployed as a fix;
recovered documents continue to be refused by the narrow document parser.
