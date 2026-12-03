# Current consumer membership qualification

The pinned Nix SDK profile additionally qualifies the actual SDK intrinsic
`MSBuild.GetToolsDirectory32()` used by C# reference imports. The logger invokes
that zero-argument intrinsic from its already loaded Microsoft.Build assembly;
the ordinary environment, assembly-byte and import-existence witnesses still
apply. This does not enable arbitrary property functions.

One Microsoft.Playwright.targets input is qualified by SHA-256
`5d2e092d501c1b4eeaff141eb69e12809f8235290ee7ad0269044cbfb40ddafc`
(the installed 1.61.0 package). Its ResolveAssemblyReferences hook adds Content,
private packaging items and a platform property. Its chmod task runs after
output/publish copying, outside this pinned SDK's design-time Compile closure.
Qualification requires an observed target trace without that chmod target and
rejects custom consumers of the package's Content/private items or platform
property. The target bytes, imported files and environment remain live inputs.
Other target/task bodies retain the existing refusal behavior.

`cli/bin/run test consumer-membership` requires a fresh
`FSHARP_CONTEXT_OUTPUT` directory. It uses an offline disposable fixture and
the exact installed package target. Eleven controls cover C# imports, unchanged
source/argument lists under three platform values, custom consumers, source and
compiler-property mutations, an unexecuted arbitrary task, byte changes and
restoration. Before this change six positive controls failed; the negative
controls already refused reuse.

The actual CubCare.Application graph now evaluates four reusable projects:
CubCare.Application, Common.Application, Common.Domain and CubCare.Domain.
Its ordinary native preparation succeeds with partial provider coverage.
This is project-membership evidence, not proof of complete public references
or of cross-file navigation; provider export closure remains separate.
