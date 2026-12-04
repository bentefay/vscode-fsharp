# Email.fs dependency documentation regression — 2026-12-04

The installed baseline reproduced the reported failure at `Email.fs:23` on
`AmazonSimpleEmailServiceConfig`: no target and “indexing budget reached”. The
normal Cosmos folder/default user settings contained no Navigator preparation
paths. This external SDK type has no workspace F# declaration to find.

The new Rust path offers the installed package's XML type documentation as an
explicit, labelled candidate. It reads nearby restore assets, preserves matches
from different target frameworks, and rechecks the documentation when selected.
It does not establish the use's assembly binding, return an exact definition,
decompile implementation, or contribute to a complete reference set.

Documentation candidates are retained before project discovery/global proof work.
An intermediate build passed after discovery but still timed out on a slower cold
run; that failure led to the early-candidate integration. The final cold response
contains the authored target with `discoveryComplete=false`, zero visited entries
and zero indexed files. Source-only projects retain their existing parse-count
guards. No query compiler/helper/decompiler was started.

## Final validation

| Gate | Outcome |
| --- | --- |
| `cli/bin/run check` | Passed; isolated serializer oracle, 487 other core tests, 4 daemon tests, 82 script/manifest tests, 140 adapter/transport contracts; 9 existing ignored core tests remain ignored |
| `cli/bin/run test adapter` | 69 passed against the real Rust backend |
| `cli/bin/run test corpus` | Required gates passed for pinned Grace, FsCheck and compiler inputs; no blocked inputs |
| Packaged `cli/bin/run test email-editor` | Five actual-F12 phases passed: cold, ready, dirty baseline, unsaved changed type, restart |

The corpus's eight separately classified historical probes include two useful
candidate outcomes and six remaining failures. They are not counted as required
passes. The broad Cosmos definition/reference inventory was not rerun and is not
claimed complete. An initial pre-change serializer test exceeded its time guard;
the final protected aggregate passed without changing that guard.

The editor test clicks the labelled choice and verifies the XML URI/full range,
the absence of routine Navigator notifications, and dirty-buffer cleanup. All
1,565 inventoried Cosmos source/project/import inputs and the SDK XML hash remained
unchanged. Both old child workspaces were removed after their branches, patches
and evidence were archived under `.cache/retired-children-20261204/`.

Final package SHA-256:
`6615028a46955ace217c124f74dfb093485746c5b4f6140e92dda4a77aa7f918`.
Native SHA-256, shared by package and corpus run:
`e9eff56085a533908cefaffced7b5cc5aa295ae8d594318a83231b4c59b74103`.

Instrumented provider-entry-to-offer times were 27.455, 21.959, 13.083, 21.004 and
42.937 ms. These include candidate operations and are not end-to-end keyboard or
general performance benchmarks. The entire editor process lifetime was 9.332 s;
there was no source/project preparation. Process-tree memory was not measured;
the new input limits are not a native RSS guarantee.

Linux x64 only: VS Code 1.148.0, Node 24.22.2, npm 11.19.1, Rust/Cargo 1.100.0,
Safe Chain 1.5.29. The protected environment has SDK 10.0.404/runtime 10.0.15, but
this test starts no .NET helper. Other platforms are untested.

## Reproduce with licensed local inputs

The generator pins the private source and SDK XML and authors literal target
ranges independently of the engine. Missing/changed inputs block the test.
Generated manifests contain private source and belong in ignored local output.

```sh
FSHARP_E2E_CODE=/usr/share/code/code \
FSHARP_E2E_VSIX="$PWD/.cache/email-navigation/navigator-cold.vsix" \
FSHARP_E2E_SOURCE_ROOT=/home/ben/Code/cosmos \
FSHARP_EMAIL_XML=/home/ben/.nuget/packages/awssdk.simpleemail/4.0.100.21/lib/net8.0/AWSSDK.SimpleEmail.xml \
FSHARP_E2E_OUTPUT="$PWD/.cache/email-navigation/new-editor-run" \
FSHARP_E2E_TRACE=1 cli/bin/run test email-editor
```

The CLI explicitly enables unsaved-only edits in the disposable profile. The
harness reverts them and verifies disk hashes. It does not write Cosmos settings,
run preparation, restore dependencies or use provider-command substitutes for F12.

Private evidence is under `.cache/email-navigation/`: `baseline/report.json`,
`choices-before/report.json`, `editor-reviewed/report.json` (intermediate cold
failure), `editor-cold/report.json` (final), `check-admission.log`,
`adapter-admission.log`, `corpus-admission.json`, and `doctor.log`.
