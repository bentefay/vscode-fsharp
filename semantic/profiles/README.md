# Pinned Nix preparation profile

`nix-sdk404-linux-x64.json` defines one Linux x64 Nix closure, not support for any
installation reporting the same versions. The exporter embeds it; Rust embeds
and independently checks it. The CLI only performs an early diagnostic check.
No dependency, minimum-age, runtime-patch or restore policy is relaxed.

The closure is SDK 10.0.404, runtime 10.0.15, FCS 43.13.404, glibc 2.44-57 and
ICU 78.3. Twenty implementation/data hashes include the actual runtime/loader,
MSBuild and locale archive. The metadata profile additionally pins FCS bytes.
Observed runtime mappings must select the pinned implementations. Reusable
membership also retains all file, missing-file, directory and raw symlink
witnesses, stable C/POSIX libc bootstrap, environment selectors, host selection,
project/import/assets hashes and source-membership checks.

The inspected Nix glibc patches select a store-specific loader cache (absent in
this closure) and support `LOCALE_ARCHIVE_2_27` before `LOCALE_ARCHIVE`. The former
must remain unset; the latter must select the pinned archive. Noncanonical
selector casing is rejected. A completely empty ELF RUNPATH is ignored by glibc;
empty components in nonempty paths still select the current directory and are
rejected. These distinctions have actual parser and namespace mutation controls.

Run through the pinned CLI environment after `cli/bin/run build --semantic`:

```sh
FSHARP_CONTEXT_OUTPUT="$PWD/.cache/new-profile-controls" cli/bin/run test nix-profile
cli/bin/run test nix-elf
cli/bin/run test metadata-profile
```

The first gate needs bubblewrap and a fresh output directory. It restores only
a disposable dependency-free fixture with cleared package sources. It verifies
fresh/restarted native import; stale project, global.json and assets; signature
reindexing; changed culture/loader selectors; archive-byte mutation; absent cache
creation; same-byte ICU symlink retarget; and structural package-target controls.
Nix mutations occur only inside read-only mount namespaces. The ELF gate tests
eight actual parser cases. Metadata checks cover aliases, internal declarations,
forwarders, generics, callable schemes against independent FCS instantiation,
producer/live-dependency role separation and XML selection/rejection behavior.
These are toolchain/fact controls, not editor or general navigation coverage.

## Cosmos qualification boundary (2026-11-27)

Actual current `obj/project.assets.json` inputs were used, never `.artifacts-e2e`.
All 27 projects evaluate; reusable membership is established for Common.Domain,
CubCare.Domain, Consults.Domain and Common.SecureMessaging. The other 23 consumers
retain unsupported target/import diagnostics, including Playwright and test
infrastructure. An all-project evaluation took 75.41 seconds with sampled peak
helper-tree RSS 355,618,816 bytes and 109 cumulative observed processes. These
are preparation measurements, not query cost or a hard memory limit.

Common.Domain's complete external inventory refuses FSharp.Data 8.2.0's
`JsonProvider` (`IsProvided=true`). A [separately versioned partial inventory](scoped-context.md)
now preserves six unknown provider domains and succeeds in native preparation;
it does not claim the old complete inventory. A selected actual
NodaTime 3.3.7 catalog exports 1,781 declarations and imports into Rust's validated
artifact, but that does not certify the complete Common.Domain import inventory.
A disposable ordinary project also completes `prepare --native-index`; this does not
establish that the actual Calls definitions or consumer reference closure work.

The pinned locale archive is about 223 MiB. Cold/restarted provider queries can
reach the existing foreground certificate budget before validation finishes;
explicit `workspace/index` validates the context outside that budget. The new
native validation job validates Common.Domain in the background and replays its
certificates within the existing foreground budget. No limit was raised. Workspace
readiness/continuation integration remains separate from that tested API. The actual five-Calls
cross-file gate, complete reverse-consumer references and packaged editor remain
blocked. No automatic project tool execution, normal-profile settings change,
implicit FCS fallback or editor action is introduced.
