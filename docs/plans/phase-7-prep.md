# Pre-Phase-7 Cleanup + Prep

Phase 6 shipped in full — the milestone at slice 6.9, and 6.10's `virtio-gpu` closing it (PR #80,
2026-12-07). Before Phase 7 (userland: an `/etc/rc` init, a shell, coreutils) starts, a close-out
review of Phase 6 identified the PR-sized chunks below, so the first shell does not land on an init
that owns every boot marker, a build that can compile one C file, and an `exec` that cannot pass an
argument.

**How to use this file:** each chunk is one session / one PR. Chunks 1–5 are close-out hygiene;
chunk 3 (the crates.io release) follows chunk 2, so the release is built by the refreshed pins;
chunk 2 (the dependency refresh) goes early, because a new compiler moves the sizes and timings the
later chunks measure, and the rest are independent. Chunk 6 (the proof battery out of `init`) and
chunk 7 (the userland build pipeline) should land **before** any Phase 7 program; chunk 8 (processes
from C) needs chunk 7. Chunk 9 was a ruling for the user and the PR that ruling cost — the ramdisk
root is retired — and chunk 10 (the Phase 7 design + slicing session) gates starting Phase 7 proper.
Chunk 11 (the Limine major) is the last chunk of the prep and lands before Phase 7's first slice; it
waits on nothing but chunk 10's place in the order, and stands alone: chunk 2 left the bootloader
where it was so that no boot measurement of this prep had two variables. The per-chunk design and
plan documents go in `docs/superpowers/{specs,plans}/` as usual; this file tracks status and links
to them rather than restating them.

> **Status convention.** A chunk's status is a GFM checkbox — `- [ ]` not started, `- [x]` done —
> checked by the PR that does the work, in that same PR. The first unchecked box in plan order is
> the next chunk. Full rule: [`docs/conventions/git-and-prs.md`](../conventions/git-and-prs.md).

**Provenance.** Written 2026-12-08 against `main` at `36eadf6`. Every constant and every "not found"
below was read in the source at that commit, not carried from a slice document; where a tracker and
the code disagreed, the code is what is recorded and the disagreement is chunk 1's to fix. The debts
themselves are not restated: [`phase-6-virtio.md`](phase-6-virtio.md#open-debts-at-phase-6s-close)
holds the one list, and a chunk here names the debts it pays by that list's slice-and-number.

## Status

- [x] **Chunk 1** — close-out truth pass: trackers, `plan.md`, conventions, the book
- [x] **Chunk 2** — dependency and toolchain refresh
- [x] **Chunk 3** — publish the library crates: `0.2.0`, Phase 6 as shipped
- [x] **Chunk 4** — marker-file pass, and the per-tick byte off the console
- [x] **Chunk 5** — read the CI runner: the measurements every slice left owed
- [x] **Chunk 6** — the proof battery out of `init`; the default boot idles
- [x] **Chunk 7** — userland build pipeline: many programs, many files, a bigger exec
- [x] **Chunk 8** — processes from C: `fork` / `execve` with arguments / `wait` / `kill`
- [x] **Chunk 9** — the ramdisk ruling (H7): the ramdisk root retired, and a firmware-framebuffer CI
      boot in its place
- [x] **Chunk 10** — Phase 7 tracker + slicing session
- [x] **Chunk 11** — Limine: `v9.x` to the current major (v12.12.0, base revision 6)

---

## What the review found

Phase 6 itself is in good order: ten slices, each with a spec, a plan ledger and a mutation record;
CI green on `main` (run of PR #80's merge, 44 m 51 s); one consolidated debt list. The review found
no defect in the drivers that needs a fix before Phase 7. What it found is a gap of the kind chunk 5
of the last prep closed — between what the servers can do and what a C program can reach — now one
layer up, plus scaffolding that was right for a driver phase and is wrong for a userland one.

**What a C program can do today.** `external/musl`'s `src/minixrs/_syscall.c` dispatches `read`,
`write`, `readv`, `writev`, `openat`, `close`, `lseek`, `brk`, `mmap`, `munmap`, `exit` and `ioctl`;
everything else is `ENOSYS`. Against a shell's needs:

| A shell needs                    | Today on `main`                                                                                                                                      |
| -------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `fork`, `execve`, `wait`         | PM serves `PM_FORK` / `PM_EXEC` / `PM_WAIT`; musl has no case for any of them. Only raw-IPC Rust (`init`) can start a process                        |
| Arguments                        | `PM_EXEC` carries one inline path (≤ 64 bytes). The kernel builds `argc = 1`, `argv[0]` = basename, no environment                                   |
| `waitpid(pid, WNOHANG)`          | `PM_WAIT` waits for any child, no options. A killed child reports status 0, and a kill does not wake a parent already blocked in `wait`              |
| `kill`, `^C`, `SIGCHLD`          | No `PM_KILL`. Three signals exist and every one terminates; no handlers, no `SIGINT`, no `SIGCHLD`. `^C` reaches the reader as byte `0x03`           |
| Descriptors across `fork`        | Not inherited — a child gets the default row. No file-description layer (each fd owns its offset), no `dup`, no `O_CLOEXEC`, `NR_FDS` = 8            |
| Pipes                            | `PFS_PROC_NR` (8) is a reserved boot slot with no ELF; `fs/pfs` is a 5-line placeholder                                                              |
| A working directory              | None. A relative path is `EINVAL`; `FS_PATH_MAX` is 64                                                                                               |
| `ls`, `rm`, `mkdir`, `stat`      | No `getdents`, `stat`, `unlink`, `mkdir`, `rename` or `chmod` request in VFS or MFS. MFS has `alloc_inode` and no free-inode; `SEEK_END` is `EINVAL` |
| A prompt                         | `ioctl` always answers `ENOTTY`, so `isatty` is false and stdout is **fully buffered** — a prompt would not appear                                   |
| Line editing                     | TTY input is raw: no canonical mode, no erase, no EOF; echo is keyboard-only and stops at 256 unread bytes                                           |
| `sleep`, `date`                  | `SYS_TIMES` is `ENOSYS`; a user process has no kernel calls and no alarm; there is no wall clock, so MFS never updates a timestamp                   |
| `login`, permissions             | PM has no uid/gid; MFS stores mode bits and checks none                                                                                              |
| More than a handful of processes | 12 fork slots (`NR_SERVED_PROCS` 32 − `FORK_POOL_BASE` 20); the four demo stubs hold four slots below the pool                                       |

Most of that table is Phase 7's own work and is chunk 10's to slice. Three rows are not, because
every Phase 7 slice stands on them and each would otherwise be discovered inside the first shell PR:
the build (chunk 7), process creation with arguments (chunk 8), and — not in the table — `init`
(chunk 6).

**`init` is the test suite.** `userland/init` is 2,922 lines of Rust that runs the stdin and `hvc0`
proof children, the FS, device and persistence demos, the write battery and the exec denials, then
forks `worker`, `/bin/hello`, `bigprog` and `/bin/fileio` in rotation for ever. Most of the 147
required markers in `tests/qemu-boot.expected` are printed by it or exist only because of its
traffic. Phase 7's first bullet — "`init`: run `/etc/rc`, respawn gettys" — replaces that program.
Done in one PR, that is the flag day the last prep's sequencing rule existed to prevent.

**The build compiles one file.** `kernel/build.rs` builds exactly `userland/<name>/<name>.c`, for
the two hard-coded names `hello` and `fileio`; the rootfs manifest is a function body, with paths
one level deep, on a 1 MiB / 128-inode image. And `VFS_EXEC_MAX` was 256 KiB against a musl-flavour
`hello` of 234,280 bytes — the smallest stdio program there is already used 89 % of the largest
executable the system could run. (Chunk 2 has since doubled the cap, and chunk 7 has paid the whole
paragraph — a table of programs built from directories, a 2 MiB / 256-inode image, and a stripped
install that leaves the largest program at 29 % of the cap; their records have the detail.)

---

## Chunk 1: Close-out truth pass

**Goal:** the documents Phase 7 starts from say what `main` is. Documentation only; no code but one
rustdoc link.

**Scope** — each item verified stale at `36eadf6`:

- **The debt list contradicts its own slice.** `phase-6-virtio.md`'s 6.8-debt-9 line says 6.10's
  window boot "is owed to the user"; the slice record above it says it passed on 2026-12-07. The
  list's lead-in still says 6.10's blind spots "join this list when they are in", with all three
  already listed.
- **`phase-6-prep.md` chunk 2 says "Tooling hand-off — outstanding".** The tooling repo's
  `verify/check-image.sh` already carries the high-stack constants (`USER_STACK_BASE` `0x3FFF_0000`,
  the guard-page rule). Confirm the other three edits of
  [`2026-09-19-user-va-map-tooling.md`](../superpowers/plans/2026-09-19-user-va-map-tooling.md) (the
  `check-driver.sh` assertion, LLVM patch 0006's dropped pin, the inverted selftest fixture) and
  record the outcome; if one is missing it is a tooling-repo plan, not an edit made from here. The
  same file's Capacity table says the qemu-smoke budget is 600 s; it is 1200 s (6.4 debt 12).
- **`plan.md`'s "Repository Structure" and "Boot Sequence" are Phase 0 sketches.** The tree omits
  `drivers/tty`, `virtio-input`, `virtio-gpu`, `userland/{worker,bigprog,hello,fileio}`, the four
  `tools/` crates and `book/`, and lists paths that are not there. `tools/mkimage.sh` and the four
  target specs it names (`aarch64-minix-kernel.json`, `aarch64-minix-user.json` and their `x86_64`
  twins) have no history — `tools/targets/` itself is live, and holds
  `aarch64-unknown-minixrs.json`. `docs/architecture.md` and the other loose `docs/*.md` did exist,
  and were retired into the book by `986e976`. The boot order shown starts `DS -> RS -> PM` and
  includes PFS; the real order is `vm, ds, tty, memory, vblk, vcon, vinput, vnet, vgpu, mfs, vfs,
  sched, rs, pm, init`. Replace both with a pointer to the book — `plan.md` is the lean tracker and
  should not hold a second copy of the architecture.
- **Crate counts.** `servers-and-drivers.md` and a `ci.yml` comment say 16 nested builds;
  `kernel/build.rs` nests 17. Another `ci.yml` comment says "nine user crates". DS's `CAP` doc
  comment says "≈11" boot servers; 12 publish. Per the markers rule, say how to count rather than
  the count.
- **The book (6.8 debt 24, 6.4 debt 12).** Still stale: `reference/minix3-mapping.md`'s "Planned"
  section and "not yet realized: grant-based safe copy, the BDEV/CDEV driver protocols";
  `roadmap.md`'s file-system section; "at the end of Phase 4" in `servers/overview.md` and
  `architecture/overview.md` (and its "State at Phase 4" column); the `worker` exec target in
  `servers/overview.md`; `reference/syscalls.md`'s "will wire up in Phase 5 and beyond".
- **Rustdoc (6.4 debt 8 / 6.7 debt 14).** Fix the unresolved link in
  `kernel-shared/src/execstack.rs` and whatever else `cargo doc -D warnings` reports there. Adding
  the doc **gate** is optional and the chunk's to decide; Phase 9 owns rustdoc proper.
- **What the ledgers left owed and no debt records.** 6.5's ledger: a re-review of `efc8d22` and
  mutation rows on the final code. 6.6's: the review-round fixes had no second fresh review. Either
  do them (both are small, and both are on `main` unreviewed) or enter them in the debt list — this
  chunk decides and says which.
- **Conventions.** Name this file wherever `phase-6-prep.md` is named as "the" prep tracker
  (`git-and-prs.md`, `docs-and-workflow.md`) — done by the PR that adds this file.

**Proof:** `dprint check` and `tools/check-md-links.py` green; `mdbook build` clean; a grep for each
stale string quoted above returns nothing.

**Done (2026-12-12).** Design approved in chat; no separate spec. What the pass found that the scope
above did not say:

- The tooling hand-off was complete: all of the hand-off plan's edits are in the tooling repository,
  so no tooling plan was written.
- `cargo doc -D warnings` had three errors in the library crates, not one — the third in
  `driver-rt`'s `mmio.rs`. All three are fixed. **No doc gate was added**; chunk 3 or Phase 9 owns
  it.
- The stale "16 nested builds" was in `ci.md`; `servers-and-drivers.md` carried the same count as
  "the 16 crates" and "not 16×", which the first pass missed and PR review caught. Both now point at
  `kernel/build.rs`'s `servers` array.
- `plan.md`'s "Build System" section named the same absent target files and a `tools/mkbootimage.rs`
  that never existed; fixed with the two sections named above.
- The roadmap's grants and musl sections were as stale as its file-system one, and the mapping
  chapter gained a Drivers table; the book's `PM_EXEC`, signals and RS paragraphs lost their Phase 4
  framing.
- **The ledgers' two reviews were done**, by fresh reviewers on `efc8d22` and `5a55b7d`: no blocker
  and no major defect in either. Their findings are entered in
  [the debt list](phase-6-virtio.md#open-debts-at-phase-6s-close), unfixed. 6.5's owed mutation rows
  were **not** run: its debt 14 already records that no boot can miss either clear.

## Chunk 2: Dependency and toolchain refresh

**Goal:** Phase 7 starts on current tools. Nothing was refreshed during Phase 6 — every slice held
the pins still so a driver bring-up failure could not also be a toolchain failure — and the phase
ran ten weeks.

**Do this second**, after the truth pass and before anything that measures. A new nightly changes
code generation, so it moves binary sizes (the musl-flavour `hello` sits 28 KB under
`VFS_EXEC_MAX`), the kernel image, clippy's verdicts and the boot's timing. Chunks 6, 7 and 8 each
record a measurement; they should record it against the compiler Phase 7 will use.

**Scope** — what is pinned, as of `36eadf6`:

- **The Rust toolchain.** `rust-toolchain.toml` pins `nightly-2026-10-01`, set on 2026-10-02. Bump
  to a recent dated nightly by the file's own recipe (`cargo fmt --all --check`, clippy with `-D
  warnings` on the workspace and both kernel builds, a QEMU boot), and fix what new lints find
  rather than allowing them. The kernel builds with `-Zbuild-std`, so an unstable-feature rename
  lands here too.
- **Crates.** The lockfile has four third-party packages, all build- or kernel-side: `arrayvec`
  0.7.6 → 0.7.9, `cc` 1.2.63 → 1.13.0, `find-msvc-tools` 0.1.9 → 0.1.17, and `shlex`. `cargo
  update`, then `cargo deny check` and `cargo audit`. `cc` is thirteen minor versions on and
  assembles the kernel's `.S` files — read its changelog for target-flag changes before trusting the
  boot.
- **GitHub Actions.** Every action is SHA-pinned with a version comment (`actions/checkout` v6.0.3,
  `Swatinem/rust-cache` v2, `taiki-e/install-action` v2, `upload-artifact` / `download-artifact` /
  `cache` v4, the Pages actions, `SonarSource/sonarqube-scan-action` v8.2.0). Re-resolve each to its
  current release's commit, keeping the SHA-plus-comment form. Check too what `install-action`
  installs unpinned (`cargo-deny`, `cargo-audit`, `cargo-geiger`, `cargo-llvm-cov`): a tool that
  floats is a gate that can change with no commit.
- **Documentation tools.** mdBook 0.5.3 (pinned in `docs.yml` and the `mdbook-preview` skill) and
  dprint's markdown plugin 0.24.0. A dprint bump can reflow every file; land any reflow as its own
  commit so the diff of the bump is readable.
- **Vendored and forked.** Limine tracks the `v9.x-binary` branch — record the commit it resolves to
  today and decide whether to move to a newer major. The musl fork is at v1.2.6; check upstream for
  a release and **record the answer only**: a musl rebase is a fork-and-tooling project, not part of
  this chunk.
- **The other repository.** The tooling repo builds its own stage-1 Rust (`+minixrs`) and LLVM for
  the SDK flavour. Whether the SDK's Rust must move with this pin is that repo's question; this
  chunk states the new nightly in a hand-off note and runs the SDK row of the matrix against the SDK
  as it stands.
- **Keeping it from drifting again.** Decide whether to add Dependabot (or Renovate) for the `cargo`
  and `github-actions` ecosystems. It opens PRs, and each PR is a 45-minute CI run; a monthly
  schedule grouped into one PR is the shape that fits. Recorded as the user's ruling either way.

**Proof:** every gate of [`ci.md`](../conventions/ci.md) green at the new pins; the mandatory
three-boot matrix, since a toolchain change is exactly what the SDK flavour's missing CI job cannot
see; the boot budget read the prescribed way against the merge base; and the sizes of the kernel
image, `hello` and `fileio` recorded before and after, so chunk 7 starts from a known number.

**Out of scope:** a Rust edition change; replacing a dependency; a musl rebase; anything in the
tooling repo.

**Done (2026-12-13).** Design approved in chat; the plan and its ledger are
[`2026-12-13-dependency-refresh.md`](../superpowers/plans/2026-12-13-dependency-refresh.md).

| Pin                               | Before               | After                                     |
| --------------------------------- | -------------------- | ----------------------------------------- |
| Rust                              | `nightly-2026-10-01` | `nightly-2026-12-13` (1.102, LLVM 23.1.7) |
| `arrayvec`                        | 0.7.6                | 0.7.9                                     |
| `cc`, `find-msvc-tools`, `shlex`  | 1.2.63, 0.1.9, 2.0.1 | removed                                   |
| `actions/checkout`                | v6.0.3               | v7.0.1                                    |
| `Swatinem/rust-cache`             | v2                   | v2.9.3                                    |
| `taiki-e/install-action`          | v2                   | v2.91.1                                   |
| `actions/upload-artifact`         | v4                   | v7.0.2                                    |
| `actions/download-artifact`       | v4                   | v8.0.2                                    |
| `actions/cache`                   | v4                   | v6.1.0                                    |
| `actions/upload-pages-artifact`   | v3                   | v5.0.0                                    |
| `actions/deploy-pages`            | v4                   | v5.0.1                                    |
| `sonarqube-scan-action`           | v8.2.0               | v8.5.1                                    |
| `cargo-audit` / `cargo-deny`      | floating             | 0.23.0 / 0.22.3                           |
| `cargo-geiger` / `cargo-llvm-cov` | floating             | 0.14.0 / 0.9.4                            |
| mdBook                            | 0.5.3                | 0.5.4                                     |
| dprint CLI / markdown plugin      | 0.57.4 / 0.24.0      | 0.67.1 / 0.31.1                           |
| Limine                            | `ee5d29c` (v9.6.7)   | unchanged — chunk 11                      |
| musl fork                         | upstream v1.2.6      | unchanged — v1.2.6 is upstream's latest   |

What the refresh found that the scope above did not say:

- **`cc` assembled nothing.** `kernel/build.rs` runs `clang` on the `.S` files itself and nothing
  called the crate; cargo's new `unused_dependencies` lint said so, and the dependency is gone, with
  the two crates it pulled in. `arrayvec` is the lockfile's only third-party package.
- **The nightly alone broke the build.** Linked against the new `compiler_builtins`, the
  musl-flavour `fileio` is 266,048 bytes, past the 256 KiB `VFS_EXEC_MAX`. The same objects relinked
  against the old rlib give the old 259,752, with either `rust-lld`, so the linker is not the cause:
  `.text` grew 1,172 bytes and the symbol tables took the rest. **`VFS_EXEC_MAX` is 512 KiB** (the
  user's ruling) as a stopgap; chunk 7 still owns the real answer.
- **New lints, fixed and not allowed:** one clippy lint in `fbcheck` whose own suggestion would not
  compile; `[lints] workspace = true` in nine manifests; the placeholder `fs/pfs` lost three unused
  dependencies. One cargo warning is left standing — `redundant_homepage` on the five published
  crates — because chunk 3's homepage change is its fix.
- **Dependabot is on** (the user's ruling): monthly, one grouped PR for `cargo` and one for
  `github-actions`. Its commits could never have passed `dco`, nor its runs `sonar`; `dco` has a
  narrow exception, `sonar` went secretless — it authenticates by GitHub OIDC, so there is no
  `SONAR_TOKEN` for Dependabot's runs to be missing — and [`ci.md`](../conventions/ci.md) has the
  rule. **Unproved until its first PR:** that a Dependabot-triggered run is granted the OIDC token.
  It does not move the nightly, the `install-action` tool versions, dprint, mdBook, Limine or the
  musl fork. **Unproved, and the first thing to read on its first run:** whether its `cargo`
  updater, which runs a stable toolchain, can resolve a workspace whose kernel manifest declares
  `cargo-features = ["per-package-target"]`. If it cannot, the cargo half opens no PR and says so in
  the Dependabot tab; the `github-actions` half is unaffected.
- **The dprint reflow** was six files and thirteen lines, in a commit of its own.
- **Unfixed, for chunk 7:** `find_compiler_builtins` in `kernel/build.rs` takes the rlib whose hash
  sorts last, not the newest. After a nightly bump the old toolchain's rlib sits beside the new one
  in `target/`; this time the new one happened to sort last. A wrong pick links and boots, and
  reports the old sizes. (Paid in [chunk 7](#chunk-7-userland-build-pipeline): the rlib is read out
  of the nested cargo's own report, and the glob is gone.)

**Measured** (2026-12-13, one dev machine, QEMU 11.0.3, musl flavour confirmed from `len=`, fed and
typed 600 s boots, the baseline at the merge base `6206690` the same day):

| Reading                            | Before          | After           |
| ---------------------------------- | --------------- | --------------- |
| Kernel ELF                         | 4,157,736 B     | 4,165,664 B     |
| `hello` (musl)                     | 234,280 B       | 236,472 B       |
| `fileio` (musl)                    | 259,752 B       | 266,048 B       |
| `hello` / `fileio` (SDK)           | not read        | 46,696 / 52,224 |
| Last required marker, disk boot    | 54.70% (~328 s) | 55.34% (~332 s) |
| Last required marker, ramdisk boot | not read        | 41.00% (~246 s) |

The boot budget does not move: 1200 s is 3.6 times the disk boot. The three-boot matrix: the SDK row
and the musl row pass all 241 checks; the `worker` row fails exactly its sixteen, by design. Disk,
reboot (7 of 7) and ramdisk pass with both screen verdicts; `diff-backends.sh` and both captures are
clean. **Not proved locally:** every workflow change — the action majors, the pinned tools, the
dprint download, Dependabot itself. The branch's first CI run is that proof.

**Tooling hand-off.** minixrs now builds with `nightly-2026-12-13`. The SDK row above ran against
the SDK as installed (clang 22.1.8, its own stage-1 Rust untouched) and passed, so nothing forces
the SDK's Rust to move; whether it should follow is the tooling repository's question.

## Chunk 3: Publish the library crates

**Goal:** crates.io carries what `main` is. The five published crates — `minixrs-kernel-shared`,
`minixrs-ipc`, `minixrs-server-rt`, `minixrs-driver-rt` and the `minixrs` facade — are all at
`0.1.0`: the `v0.1.0` tag (created 2026-07-28) points at a commit of 2026-06-09, inside Phase 3.
`main` is 485 commits and about 17,800 added lines past that tag in those five crates alone: the
registry's `kernel-shared` predates the errno renumber (5.0), grants, the file-system and driver
request bands, and the D8 freeze; its `driver-rt` is the four-line placeholder, with no virtio
transport in it.

**Do this after chunk 2**, so the release is built and verified by the pins Phase 7 will use, and
`release.yml`'s own action SHAs are the refreshed ones.

**Scope:**

- **The version.** `0.2.0` in `[workspace.package]` — every one of the five has breaking changes
  since `0.1.0`, and under `0.x` semver that is a minor bump. One version for all five, as
  [`RELEASING.md`](../../RELEASING.md) has it.
- **Manifests that describe Phase 3.** `minixrs-driver-rt`'s description lists "VirtIO block, net,
  console, memory" and omits input, GPU and the two transports; `minixrs-ipc`'s lists three of the
  IPC primitives; check all five, and their `keywords` / `categories` / `readme` (only the facade
  names one).
- **The homepage.** `[workspace.package]` sets `homepage` to the GitHub URL, the same as
  `repository`. Change it to `https://minix.rs` (the user's ruling, 2026-12-08), which answers `301`
  to `https://minixrs.org/`; `repository` stays the GitHub URL. No manifest carries an email —
  `authors` is a name only — and that stays so.
- **What the registry build will do.** These are `no_std` crates on a pinned nightly, and
  `minixrs-ipc` is an aarch64 `svc` stub. No crate declares `rust-version` or a
  `[package.metadata.docs.rs]` target, so docs.rs builds for x86_64 by default. Decide what each
  crate's docs.rs page should be built for, and state the toolchain requirement in the crate docs.
  `cargo doc -D warnings` already fails in `kernel-shared` (chunk 1 fixes the link); a release is
  the reason to make it pass.
- **The whole-chain dry run** `RELEASING.md` prescribes — `cargo package` of the five together —
  before the tag. Read the packaged file lists: `kernel-shared` has grown an 877-line `rootfs.rs`
  describing this repository's root image, and a published crate should not carry what only this
  repository's build uses.
- **What the published ABI means.** `kernel-shared` *is* the D8 ABI. Say in its crate docs and in
  [`abi.md`](../conventions/abi.md) how a crate version relates to an ABI bump — recommended: every
  deliberate ABI change is at least a minor version, so `0.2.0` is the frozen-at-5.6 ABI plus Phase
  6's additive names, and chunk 8's deliberate change is `0.3.0`.
- **A cadence, so this does not recur.** Add to `RELEASING.md` and the slice workflow: a release at
  each phase close, cut by the close-out prep. Optionally a `CHANGELOG.md` (there is none), one
  entry per release, pointing at the phase tracker rather than restating it.

**The tag is the user's to push.** `git push origin v0.2.0` is what publishes, and a crates.io
publish **cannot be undone** — a version can be yanked, never replaced or deleted. The chunk's PR
carries the version bump, the manifest and doc edits and the dry-run record; the tag follows the
merge, by hand, and needs the `CARGO_REGISTRY_TOKEN` secret to still be valid.

**Proof:** the dry run green; after the tag, the `Release` workflow green, `cargo search` showing
`0.2.0` for all five, and a scratch crate outside the workspace that depends on `minixrs = "0.2"`
building for `aarch64-unknown-none`.

**Out of scope:** publishing any `publish = false` crate (the kernel, servers, drivers, tools); a
`1.0`; a second release for chunk 8's ABI change, which Phase 7's own close-out cuts.

**Done (2026-12-19) — the PR's half; the tag is still the user's to push.** Design approved in chat;
the plan and its ledger are
[`2026-12-19-crates-release.md`](../superpowers/plans/2026-12-19-crates-release.md). What the chunk
found that the scope above did not say:

- **No stored token any more.** The scope's last paragraph expected `CARGO_REGISTRY_TOKEN` to still
  be valid; nothing could say whether it was — the secret dates from 2026-06-10, the run that
  published `0.1.0` that day is its only success, and the logs of the two failed runs since (the
  same day, and the `v0.1.0` re-tag of 2026-07-28) have expired. `release.yml` now authenticates by
  crates.io Trusted Publishing (the user's ruling), as `sonar` has by OIDC since chunk 2. **Owed
  before the tag, by the user, on crates.io:** a trusted publisher on each of the five crates —
  [`RELEASING.md`](../../RELEASING.md) has the fields. **Unproved until the tag:** the whole
  exchange. A crate missing its setting is where the run stops, with the crates ahead of it
  published; the workflow skips what is already on the registry, so the run can be re-run once the
  setting is there. It also refuses a tag that does not name the manifests' version.
- **The crates build on stable.** None of the five uses an unstable feature. Built and tested
  outside the workspace, for the host and `aarch64-unknown-none`: 1.85 and 1.86 fail on
  `is_multiple_of`, 1.87 on a let-chain in `driver-rt`, 1.88 passes with the same 526 tests. All
  five declare `rust-version = "1.88"`. No CI job holds that number; `RELEASING.md` makes re-reading
  it a release step.
- **`rootfs.rs` stays published** (ruling). It is not build-only: `memory`, `virtio-blk`, MFS, VFS
  and `init` read it at run time, so it cannot leave the crate without a sixth published crate. The
  crate docs say it is outside the D8 freeze.
- **docs.rs builds all five for `aarch64-unknown-none`**, and `cargo doc -D warnings` for that
  target is now a step of the blocking `clippy` job — the gate chunk 1 left to this chunk.
- **Every manifest was stale, not two.** `server-rt`'s description predated the kernel-call
  wrappers, DS and the device request codecs; `kernel-shared`'s named three of the ABI's parts. Each
  of the five has a README now (only the facade had one).
- The ABI-and-version rule is in [`abi.md`](../conventions/abi.md#crate-versions-and-the-abi); the
  cadence in `RELEASING.md` and the
  [slice workflow](../conventions/docs-and-workflow.md#phase-close-cut-a-release); there is a
  [`CHANGELOG.md`](../../CHANGELOG.md).
- No published file carries an email address — the `0.1.0` tarballs were read too.

**The dry run** (`cargo package` of the five together, 2026-12-19, `nightly-2026-12-13`): all five
verify-build against the temporary registry, with no warning — `redundant_homepage`, left standing
by chunk 2, is gone.

| Crate                   | Files | Size      | Compressed |
| ----------------------- | ----- | --------- | ---------- |
| `minixrs-kernel-shared` | 26    | 436.1 KiB | 119.4 KiB  |
| `minixrs-ipc`           | 6     | 9.1 KiB   | 3.7 KiB    |
| `minixrs-server-rt`     | 17    | 93.1 KiB  | 28.0 KiB   |
| `minixrs-driver-rt`     | 16    | 224.9 KiB | 59.8 KiB   |
| `minixrs`               | 6     | 7.0 KiB   | 2.7 KiB    |

Each list is the crate's `src/*.rs`, its `README.md`, and cargo's own four files (`Cargo.toml`,
`Cargo.toml.orig`, `Cargo.lock`, `.cargo_vcs_info.json`); nothing else is packaged. The compressed
sizes move by 0.1 KiB from commit to commit, with the hash in the last of those.

**Not done here, and owed after the merge:** the tag, the `Release` run, `cargo search` showing
`0.2.0` five times, the five docs.rs builds, and the scratch crate on `minixrs = "0.2"`. They cannot
precede the publish, and the publish cannot be undone.

## Chunk 4: Marker-file pass, and the per-tick byte off the console

**Goal:** pay the marker debts in one pass, **before** chunk 6 moves a hundred markers, so that move
is checked by files that are already honest.

**Scope:**

- **Forbid the `FAIL` lines nothing forbids (6.4 debt 6).** About thirty families are printed by
  code and absent from every `.forbidden` file: `memory`'s `ramdisk FAIL`; MFS's `bdev.ds`,
  `bdev.deny`, `bdev.tail` and `mount`; VFS's `fs.ds`, `fs.mount`, `fs.deny`, `fs.indirect`,
  `fs.selfcheck`, `exec.stage`, `cdev.write`, `cdev.short` and `cdev.deny`; PM's `exec.vm`, `copy`,
  `grant.deny` and `vfs.ds`; init's `vfs.long`, `fs.read`, `fs.fd`, `exec.deny`, `vfs.deny` and
  `open.deny`. Derive the list by script from the source rather than by hand, and say in
  `testing-and-markers.md` how to re-derive it.
- **Require `[dma] vnet` (6.9 debt 10).** The other four drivers' lines are required.
- **Take the per-tick byte off the serial line** (6.7 debts 7 and 12, 6.8 debts 12 and 20).
  `clock.rs` prints the running process's initial on every tick, ungated. It breaks `grep -F`
  markers mid-line, is why the screen check tolerates lost letters, and would be interleaved with
  every character of an interactive shell session. This is a design, not a deletion: the trace
  samplers in [`testing-and-markers.md`](../conventions/testing-and-markers.md) read it, so the
  chunk either moves the sampler's evidence to a `[diag]` line or a counter, or puts the byte behind
  a feature the default boot does not set — and then tightens the screen check's tolerance to match.
- **Tie `user_stub.S`'s endpoints to `com.rs`** (6.10's own debt): generate the five constants or
  assert them at build time, so the next boot slot cannot forget them. The first Phase 7 server
  (PFS, if chunk 10 keeps it) is exactly that slot.

**Proof:** each newly forbidden line is observed failing a boot under a mutation that prints it (a
sample per server, not all thirty); the three CI boots stay green; a boot log contains no stray
letter inside a console line. Re-run the mutations of
[`testing-and-markers.md`](../conventions/testing-and-markers.md) that the tick byte's removal
touches.

**Done** (2026-12-19). Spec:
[`2026-12-19-marker-pass-design.md`](../superpowers/specs/2026-12-19-marker-pass-design.md)
(decisions `M1`–`M7`); plan and ledger:
[`2026-12-19-marker-pass.md`](../superpowers/plans/2026-12-19-marker-pass.md). The working rules are
in [`testing-and-markers.md`](../conventions/testing-and-markers.md).

- **The forbidden lines are derived, and there were 29, not "about thirty" by hand.**
  `tools/derive-fail-markers.sh` reads every `FAIL` literal out of the source, gives it its
  speaker's prefix and reports the families no forbidden file covers: `memory` 1, MFS 6, PM 6, VFS
  9, `init` 6, and `[diag tty] virtio FAIL`. All 29 went into the common forbidden file with their
  full prefix; none is legitimate on either backend; the script now reports nothing. It differs from
  the list in this chunk's scope above: `fs.indirect` and `fs.selfcheck` are MFS's, not VFS's; PM's
  `magic` and `grant.test` and VFS's `cdev.ds` and `mem.ds` were not on it. PM's `grant.test FAIL`
  had looked covered because the same words, without a prefix, are in VFS's line. `[diag tty] virtio
  FAIL` cannot print today — TTY links `driver-rt` and calls none of `adopt` — and is forbidden
  because the script attributes a library's lines to every crate that links it. The script is a
  tool, not a CI gate, and was run on macOS only.
- **`[dma] vnet va=0xc0000000 pages=16` is required** of every full boot.
- **The per-tick byte is behind a kernel feature, `tick-trace`, off by default.** This chunk's scope
  says the trace samplers read the byte. Nothing did: its only consumers were `fbcheck`'s tolerance
  and comments. No replacement evidence was added.
- **`fbcheck` allows no stray byte.** The 120-byte cap, the typed-row exemption, `--was-typed` and
  the verdict's `stray=` / `worst=` fields are deleted; a row is placed byte for byte. Letters lost
  from a row — the first entry of 6.7's debt 7 — now fail.
- **`user_stub.S` takes its five endpoints from `com.rs`**, as `-D` defines `kernel/build.rs`
  computes; the file refuses to assemble without them.
- **Marker totals**, counted from the files: 148 expected and 110 forbidden in the common pair, 8
  and 5 per backend, so **271** for each full boot (241 before), and still 7 for the reboot.

**Observed.** Musl flavour, fed and typed, 600 s each, 2026-12-19:

| Boot    | Marker files | Screen check                              | Capture                 | Reached        |
| ------- | ------------ | ----------------------------------------- | ----------------------- | -------------- |
| disk    | 271 of 271   | `typed=yes` look 1, `scrolled=yes` look 9 | `netdump: ok tx=1 rx=1` | `[ipc 57.0 M]` |
| ramdisk | 271 of 271   | `typed=yes` and `scrolled=yes`            | `netdump: ok tx=1 rx=1` | `[ipc 56.3 M]` |
| reboot  | 7 of 7       | —                                         | —                       | —              |

`diff-backends.sh` is clean across the pair. The disk boot's last required marker (`[diag vfs]
pm-exit reset closed=1`) sits 55.3 % into its 600 s log. Neither full log has a letter inside one of
`bigprog`'s dot runs; a 45 s stub-free boot built with `tick-trace` has 382.

| # | Mutation                                          | Boot              | Observed                                                                                                         |
| - | ------------------------------------------------- | ----------------- | ---------------------------------------------------------------------------------------------------------------- |
| 1 | `memory`: the `GET_RAMDISK` result check inverted | stub-free         | `FORBIDDEN [diag memory] ramdisk FAIL`                                                                           |
| 2 | MFS: the `/etc/motd` comparison inverted          | stub-free         | `FORBIDDEN [diag mfs] fs.selfcheck FAIL`                                                                         |
| 3 | VFS: the banner write's length check inverted     | stub-free         | `FORBIDDEN [diag vfs] cdev.write FAIL`                                                                           |
| 4 | PM: the raw `sys_copy` result check inverted      | stub-free         | `FORBIDDEN [diag pm] copy FAIL`                                                                                  |
| 5 | `init`: the reused descriptor expected to be 5    | stub-free         | `FORBIDDEN minix.rs init: fs.fd FAIL`                                                                            |
| 6 | the kernel's `[dma]` line not printed for `vnet`  | stub-free         | `MISSING [dma] vnet va=0xc0000000 pages=16`                                                                      |
| 7 | one `-D` define renamed in `build.rs`             | build             | `error: "user_stub.S needs its five ENDPOINT_* defines from kernel/build.rs"`                                    |
| 8 | TTY: a scroll repaints nothing (6.7's mutation 7) | default, fed disk | `typed=yes`, then ten looks `FAIL screen row 36 is not in the serial log's console text`                         |
| 9 | TTY: the screen is not given any `o`              | default, fed disk | three typed looks `FAIL screen row 0 is not in the serial log's console text: "minix.rs cnsle: tty nline (EL0)"` |

Mutation 9's dump and log, given to the checker as it stood before this chunk (`b1c30dc`), answer
`fbcheck: ok … stray=24 worst=4 scrolled=no`: a screen missing every `o` passed, with no tick byte
in the log at all — the missing letters themselves were read as tick bytes. 6.7's other screen
mutations and 6.8's typed-row ones were not re-booted; `fbcheck`'s 154 host tests are their record.

**Left open.** A kernel trace line can still begin inside a console line, so a `minix.rs …` marker
can still be split; existing short markers were not lengthened (chunk 6 rewrites them). A stray byte
directly after the `fb ok` line on a full, unscrolled screen reads as `scrolled=yes`. The derivation
script misses a `FAIL` that comes out of a format field or a helper in another file. `[dma] vnet`
does not carry the card's INTID, which no line prints. The spec's planned "every byte belongs to a
line" log check was not built — the dot-run count and the screen check stand in for it — and the two
remainders this chunk left in
[`phase-6-virtio.md`](phase-6-virtio.md#open-debts-at-phase-6s-close)'s debt list name no owner. The
plan's ledger has all seven rulings made past the spec.

## Chunk 5: Read the CI runner

**Goal:** thirteen debts say "owed to this branch's first CI run" and the tracker records no reading
of any. Every one of those runs has since happened and passed. Read them.

**Scope:** from the logs of the merged runs (PR #80's is the one that has every device), record in
`phase-6-virtio.md`'s Boot budget section and [`ci.md`](../conventions/ci.md): the runner's TCG
factor against the local figures (6.4 debt 13); the last required marker's position in each full
boot; the firmware and image behaviour (6.4 debt 7); the fed boots and the feeder's gap (6.5 debts 4
and 18); `SETTLE` / `GAP` and the pipe chardev (6.6 debts 2 and 7); QEMU and firmware versions and
the Miri time (6.7 debts 10 and 11, 6.8 debts 16 and 17); slirp and the capture (6.9 debt 7); and
whether the runner's firmware leaves the GPU alone (6.10). One run made **without** `ipxe-qemu`
answers 6.9 debt 6. Close each debt it reads; leave open, by name, any the logs cannot answer.

No code. If the runner's factor shows a boot near its timeout, that is a finding for chunk 6, which
changes what a boot does.

**Proof:** the "CI's runner, unmeasured" group of the debt list is empty or names only what a log
cannot show.

**Outcome** (2026-12-20). Read from four merged runs — PR #80's, its merge, chunk 3's merge and PR
#86's — and recorded under [The runner, read](phase-6-virtio.md#the-runner-read), with
[`ci.md`](../conventions/ci.md)'s "unmeasured until the first CI run" passages replaced by what was
read. There is no spec or plan file: the chunk is a reading, and this paragraph is its ledger.

- **The boot reaches its markers sooner on the runner than on the dev machine, not later.** The disk
  boot's last required marker is about 300 s into its 1200 s (4.0x), the ramdisk boot's about 184 s
  (6.5x), the reboot's about 29 s into 180 (6x), each a projection by the clock from the byte
  fractions recorded beside it; the 6.10 branch read about 331 s and 258 s locally. Four runs span
  0.6 points. Nothing is near a timeout, so there is no finding for chunk 6 — only a better
  instrument: compare two runs' artifacts, not two local boots.
- **The runner is QEMU 8.2.2 and Debian's edk2 2024.02**, and everything the slices measured on QEMU
  11 and Homebrew's edk2 holds there: the disk boot, the fed boots and the pipe chardev, the typing,
  the screen check, slirp and the capture, the GPU left alone by the firmware. Miri takes 13 to 23
  minutes of its 120.
- **One difference found:** the runner's firmware brings IPv6 up on the NIC and sends two frames
  from its MAC before the kernel starts. No check trips on it.

**Rulings.** (1) *No timeout moved*, though 6.4's debt 13 allowed lowering at "far more than 3x":
4.0x was judged not that, and chunk 6 changes the boot. If wrong, each booting run goes on spending
about 34 minutes it does not need. (2) *The `ipxe-qemu` run is this chunk's own PR*, which removes
the package — the one edit outside documentation, against "No code" above, because the debt needs a
run and a throwaway branch would leave the package in. If wrong, the PR's boot fails and the package
goes back. (3) *`SETTLE` and `GAP` were called held for `hvc0` in the boots read*, from the IPC
counter between two lines and the marker file's account of when the first prints — an inference from
a sampled trace, not a line that says so. If wrong, the `hvc0` park and re-post are unproved on CI
as they were before. (4) *The Miri limit stays at 120 minutes.*

**The Proof was met in two steps.** The four runs read all installed `ipxe-qemu`, so 6.9 debt 6
waited on this PR's own run, made without it: run 50653810681, on `55e6dd7`: apt lists `ipxe-qemu`
only among the recommended packages it was told to skip, all three boots end at their timeouts, both
full boots pass their 271 marker checks and the reboot its 7, both screen verdicts and both captures
pass, and no log names `efi-virtio.rom`. The disk boot's last marker is at 24.00 % of its log and
the ramdisk boot's at 14.49 %, inside the four runs read before it. The one item left that a log
could show and these do not is a run with no musl sysroot cached.

**Left open**, by name, in the debt list: the serial probe's two drains (6.5 debt 18), a line that
says `SETTLE` and `GAP` held (6.6 debt 2), `mkimage`'s freshness to the nested cargo (6.4 debt 7),
the firmware's bytes on `hvc0` and Linux's FIFO residue (6.6 debt 7), `QueueNumMax` and the raw
feature offers (6.8 debt 16, 6.9 debt 7), `virtio-input`'s Miri leaks (6.8 debt 17), both of which a
log cannot show or these did not.

## Chunk 6: The proof battery out of `init`; the default boot idles

**Goal:** Phase 7 can replace `init` without blacking out the boot markers, and the kernel's idle
path is proved by the default boot.

**Scope:**

- **Split `userland/init`.** The battery — the stdin and `hvc0` proof children, `fs_demo`,
  `dev_demo`, `persist_demo`, the write battery, the exec denials, the fork rotation — moves to a
  program of its own that `init` starts and waits for. `init` keeps what PID 1 does: announce, start
  the battery, reap. Phase 7 then swaps "start the battery" for "run `/etc/rc`", and the battery
  becomes one line of that file.
- **Decide the marker prefix once.** Twenty-two required lines begin `minix.rs init:`, and the
  `[ksys SYS_FORK] … child_nr=20/21/22` lines encode init's first three forks. Either the battery
  keeps printing the old prefix (no marker moves, and the text lies) or every line moves in this one
  PR. Recommended: move them, once, here — the H1 argument for reserving the driver slots together.
- **End the rotation.** A battery that finishes lets `init` block in `wait`, so the default boot
  idles. Make `[idle] wake ok` a required marker and **delete the `idle-probe` feature** from the
  kernel and init (6.1's debt, I14) — with it 6.5 debt 2 and 6.6 debt 9, since both proof children
  then run in the boot that idles. The rotation is what exercises exec-teardown repeatedly and what
  M18 (the `TPIDR_EL0` bug) was found under; keep a bounded number of rounds, and say what the
  number is for.
- **Decide the stubs' default.** Stubs A–D are built and booted by default and hold proc slots
  16–19. They are regression coverage for Phase 2–3 mechanisms, and 6.8 debt 7's typed look needs
  them on. Chunk 10 needs to know whether Phase 7 counts 12 fork slots or 16; this chunk either
  leaves the default and records why, or flips it and moves the markers in the same PR.
- **Make the battery idempotent on a used image if it is cheap** (6.4 debt 4): the reboot boot
  checks 7 lines because the battery cannot run twice on one disk.

**Proof:** the same marker set, renamed, green on all three boots; `[idle] wake ok` required and
observed; a mutation that keeps `init` from reaping fails a boot. The boot budget is re-measured the
prescribed way against the merge base — a boot that ends its rotation is a different boot. This is a
**mandatory** three-boot-matrix change.

**Out of scope:** `/etc/rc`, a shell, any new syscall. `init` stays raw-IPC Rust here.

**Done** (2026-12-20). Spec:
[`2026-12-20-battery-split-design.md`](../superpowers/specs/2026-12-20-battery-split-design.md)
(decisions `B1`–`B12`); plan and ledger:
[`2026-12-20-battery-split.md`](../superpowers/plans/2026-12-20-battery-split.md). The working rules
are in [`servers-and-drivers.md`](../conventions/servers-and-drivers.md#init-pid-1),
[`testing-and-markers.md`](../conventions/testing-and-markers.md) and
[`build-and-boot.md`](../conventions/build-and-boot.md); how it works is in
[the book](../../book/src/servers/overview.md#init-pid-1).

- **`init` is a PID 1 and nothing else; the proofs are `userland/battery`.** `init` says hello,
  forks, execs the boot module `battery`, reaps it by pid, prints `minix.rs init: battery ok` for
  the one status that is a pass (`BATTERY_PASS`, a positive sentinel — 0 is what a kill leaves) or a
  forbidden `battery FAIL`, and parks in `read(0)`. The battery is exec-only like `worker` and not
  on the root filesystem, so `/etc/rc` cannot name it by path until chunk 7's manifest installs it.
  (Chunk 7 did not install it — its table is of C programs, and the battery is still a boot module;
  how `/etc/rc` names it is [chunk 10](#chunk-10-phase-7-tracker--slicing-session)'s to decide.) It
  is the first forked process that itself forks, waits and exits.
- **Every line moved once.** Twenty-one of the twenty-two required `minix.rs init:` lines are
  `minix.rs battery:` now, with every forbidden `FAIL` line of the proofs and the reboot pair's
  `persist` lines; `hello via VFS write` stays `init`'s. `dev.null ok n=35` became `n=33`, since the
  probe wrote `init`'s hello line and now writes a 33-byte text of the battery's. The fork-slot
  lines were recomputed from the logs: the battery is in slot 20, its `read(0)` child in 21, its
  `/dev/hvc0` child in 22 and the rotation's first `worker` in 23 — seven asserted lines where there
  were five, and ten with mutation 4's three (below). Each is inside its trace's six-call head, so
  no head constant moved, but two of the three heads have no room left: the six asserted forks are
  the whole `SYS_FORK` head, and the first worker's exit can be the sixth on a stubs-on boot. The
  margins and the rule for whoever adds a fork are in
  [`testing-and-markers.md`](../conventions/testing-and-markers.md#markers) (the fork-cycle bullet).
- **The rotation ends: three rounds of four.** Each round forks `worker`, `/bin/hello`, `bigprog`
  and `/bin/fileio` together and reaps all four, every exit status checked, and the battery prints
  `rotation ok rounds=3 n=12`. The first round is every program's first exec, the second runs each
  slot again after a teardown, the third reuses a slot already reused once. Forking the four
  together is what keeps `hello` and `fileio` overlapping (M18's `TPIDR_EL0` proof): the old
  rotation overlapped them only because its first reap took stub D's zombie.
- **"Require `[idle] wake ok`" and "decide the stubs' default" were one decision.** Stubs A, B and C
  never block, so a boot that has them cannot idle. The user's ruling (2026-12-20) was to flip the
  default: `boot-stubs` is **off** on the kernel and PM, `--features boot-stubs` turns the stubs on,
  and `--no-default-features` is accepted and means nothing. **Phase 7 counts 12 fork slots**, 20 to
  31 — slots 16–19 stay reserved for the stubs, so the pool did not move and chunk 10's capacity
  line stands. The eleven lines only the stubs cause left the common expected file for a pair of
  their own, `tests/qemu-boot.stubs.*`, checked by `tools/check-boot-log.sh stubs` on a fourth,
  short CI boot.
- **A stub-free boot already idled.** Read before any code changed: `[idle] wake ok` at byte 12,996
  of a 60 s stub-free log, ahead of `fs.hole ok` — the first time every process waits on the disk.
  6.1's "the empty run queue is unreachable in today's boot" predated the virtio drivers. So the
  line is required of both full boots, and what it proves is the idle path — `wfi`, an interrupt, a
  process picked — **not** that the boot comes to rest. Rest is an observation (below), not a gate.
  The `idle-probe` feature is deleted from the kernel and `init`, with `idle.park`; both proof
  children now run in the boot that idles.
- **The typed look no longer needs the stubs** (6.8 debt 7). The battery prints `kbd wait` when its
  rotation is over and the `read(0)` child is the only child left; `tools/screendump.sh` types once
  that line and `stdin ok` are both in the log. From the later of the two the battery and `init` are
  in `wait()` and the child in `read(0)`, so the console is silent until the keys arrive — by
  construction, where the old gate was a stretch of the boot that only stub C's flood made long
  enough. The typed look normally answers `ok … scrolled=yes typed=yes` in one dump.
- **6.4 debt 4 is not paid.** The battery was not made idempotent on a used image: with no `unlink`
  it cannot put the image back, and teaching each probe to accept its own leftovers would change
  what the probes prove. The reboot is still judged by `persist gen=1` and stopped. The debt keeps
  its owner.
- **A gap found in PM, and left to chunk 8.** A child killed while its parent is already blocked in
  `wait` wakes nobody, so a battery killed under `init`'s wait, or a rotation child killed under the
  battery's, is silence and not a `FAIL` line. Chunk 8's scope already names the fix.
- **Marker totals**, counted from the files: 146 expected and 113 forbidden in the common pair, 8
  and 5 per backend, so **272** for each full boot (271 before: eleven stub lines out, two fork
  lines, three overlap lines, four new required lines and three new forbidden families in); 3 and 4,
  still **7**, for the reboot; and 11 expected with the stubs' 1 and the common 113 forbidden,
  **125**, for the stubs boot. There are ten marker files, five pairs.
- **The budget, re-measured, and the timeouts.** A boot that comes to rest stops writing, so a byte
  fraction of its log is no longer a time; the figures below are wall-clock seconds from `cargo run`
  to the last required marker. Locally a full boot is given 60 s where it was given 600. CI's
  `qemu-smoke` gives the full boots 180 s (1200 before), the reboot 90 (180), the new stubs boot 90,
  `FEED_CONSOLE_CEILING` 280 (1300) and the job 60 minutes (90): 540 s of boots where there
  were 2580.

**Observed.** Musl flavour, dev machine, QEMU 11.0.3, 2026-12-20, two readings of each new boot:

| Boot                            | Last required marker                | Reached at     | CI timeout |
| ------------------------------- | ----------------------------------- | -------------- | ---------: |
| disk, fed and typed             | `minix.rs init: battery ok`         | 24.5 s, 24.7 s |      180 s |
| ramdisk, fed and typed          | `minix.rs init: battery ok`         | 24.2 s, 24.4 s |      180 s |
| reboot                          | `minix.rs battery: persist gen=1`   | 8.0 s, 8.0 s   |       90 s |
| stubs (`--features boot-stubs`) | the last of the eleven stub lines   | 8.3 s, 8.5 s   |       90 s |
| merge base `1b01332`, disk      | `[diag vfs] pm-exit reset closed=1` | 394 s          |     1200 s |

The kernel's banner is about 8 s after launch, and the guest's own work up to `rotation ok` is about
half a second; the rest of a full boot's 25 s is the host's clock — the feeder's settle and gaps,
fourteen keys at half a second. The merge-base boot was stubs-on, fed and typed, 600 s, its marker
65.06 % into its log. The four timeouts were set from these local readings alone. **The runner's
first run** (PR #88, 2026-12-21, QEMU 8.2.2) passed all four boots, 272 / 7 / 272 / 125, and by the
scripts' own clocks both full boots ran as they do locally: the feeder fed its probe after 18 s, and
the dumper saw `kbd ok` and passed at its first look after 25 s. The reboot and the stubs boot print
no clock, so their margin on the runner is known only as "inside 90 s".

That run also failed SonarCloud's duplication gate (13.9 % of new lines against 3 %), all of it
between `userland/battery/src/main.rs` — new in full to Sonar, being a rename — and
`userland/init/src/main.rs`. `sonar-project.properties` now leaves `userland/**/src/main.rs` out of
duplication detection (a ruling made with the user; if wrong, real copy-paste between the userland
test programs goes unflagged). About 46 lines of helpers are copied between the two programs and a
shared crate for them is left open.

**Also observed, on the tree as merged** (same day; the unmutated record behind the table below).
Disk and ramdisk, fed and typed, 60 s: 272 of 272 each, `typed=yes` and `scrolled=yes` at look 1,
`netdump: ok tx=1 rx=1`, `diff-backends.sh` clean; the reboot 7 of 7; the stubs boot 125 of 125.
`[idle] wake ok` is line 204 of the disk log and 247 of the ramdisk one.

- **At rest.** After `init: battery ok` the IPC counter advances some 14 to 20 calls a second (the
  samples run 22,900 to 23,400 in 35.5 s on disk, so 500 to 700 calls) — RS, SCHED and the servers
  they call — and the log gains one sampled line every six or seven seconds and nothing else. An
  unfed boot rests at the same rate after `rotation ok`.
- **A stubs-on full boot** (`--features boot-stubs`, fed, typed, 600 s) passes the `disk` checks but
  for `MISSING [idle] wake ok` and passes `stubs` whole; `init: battery ok` at 364.6 s; it never
  rests (about 97,000 calls a second, stub C's).
- **Typing held back 60 s after the gate** still gives `typed=yes` and `scrolled=yes`.
- **A fed boot without the dumper loses exactly four lines** (`key ok`, `[diag tty] kbd ok`, `kbd ok
  n=14`, `init: battery ok`); **an unfed one exactly eight** (those, with `cons.other ok`, `hvc0
  ok`, `stdin ok` and `kbd wait`).
- **The host-side proofs of the spec's §3**, observed on the review-fix tree:
  `tools/derive-fail-markers.sh` prints nothing on stdout and exits 0 (106 families, 291 variants,
  none uncovered); `cargo clippy -p minixrs-kernel --target aarch64-unknown-none -- -D warnings` is
  clean with default features and with `--features boot-stubs`, musl flavour, and so is the
  workspace run; `cargo test -p minixrs-battery -p minixrs-init` passes 16 and 7 tests (PM's 28
  beside them).

**The flavour matrix** — the
[three-boot matrix](../conventions/ci.md#the-sdk-flavor-has-zero-ci-coverage) this chunk's proof
line calls mandatory, run on the whole-branch review's code commit (`dec6d32`), same day and
machine, load average 1.3 to 3.5. Every row is a default-feature disk boot, fed and typed, 60 s; the
flavour is read from the build's warning and from `len=` on the log's `name=hello` line.

| Row             | Forced by                                                  | `hello` `len=` | `check-boot-log.sh disk`              | Screen                                 | Capture        | `battery ok` at |
| --------------- | ---------------------------------------------------------- | -------------: | ------------------------------------- | -------------------------------------- | -------------- | --------------: |
| SDK             | `MINIXRS_SDK` unset, the SDK installed at its default path |         46 696 | 272 of 272                            | `typed=yes`, `scrolled=yes` at look 1  | `ok tx=1 rx=1` |          22.4 s |
| in-tree musl    | `MINIXRS_SDK=/nonexistent`                                 |        236 472 | 272 of 272 (two boots)                | the same                               | `ok tx=1 rx=1` |  24.4 s, 24.6 s |
| worker fallback | that, and `target/musl-sysroot` moved aside                |         14 856 | 256 of 272: 16 `MISSING`, 0 forbidden | the same (`wraps=4` where musl has 12) | `ok tx=1 rx=1` |          24.1 s |

The fallback row lost exactly the sixteen lines
[`ci.md`](../conventions/ci.md#the-sdk-flavor-has-zero-ci-coverage) says it must — `hello`'s five,
`fileio`'s ten and `[diag vfs] pm-exit reset closed=1` — and **nothing this chunk added**: `rotation
ok rounds=3 n=12` (the rotation accepts `worker`'s `0x5A` from the two stand-ins, ruling 3 of the
plan, and this row is what that is for), `child_nr=24`, `child_nr=25`, `SYS_EXEC target=26
name=fileio`, `exec stack ok`, `kbd wait`, `[idle] wake ok` and `init: battery ok` all printed, and
no forbidden line fired. The sysroot was moved back afterwards and the musl flavour rebuilt (`hello`
236 472 bytes again). On the musl row the whole standing set was re-taken on that tree: disk 272 of
272, its reboot 7 of 7 (`persist gen=1` at 8.0 s), ramdisk 272 of 272 (`battery ok` at 24.5 s), the
stubs boot 125 of 125 (its last line at 8.3 s), `diff-backends.sh` clean, both screen verdicts at
look 1, both captures `ok tx=1 rx=1`; and an unfed disk boot again lost exactly the eight
host-helped lines.

| #  | Mutation                                                       | Boot                     | Observed                                                                                                                                                      |
| -- | -------------------------------------------------------------- | ------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1  | `init` skips its `PM_WAIT` and parks at once                   | default, fed, typed      | `MISSING minix.rs init: battery ok` and four more: `init`'s `read(0)` ate the feeder's probe, so `stdin ok` and the keyboard's three went too                 |
| 2  | the battery exits 0                                            | default, fed, typed      | `FORBIDDEN minix.rs init: battery FAIL` (`status=0x0`), `MISSING … battery ok`; the screen check still passes                                                 |
| 3  | `worker`'s status judged wrong from round 2 (at the call site) | default, fed, typed      | `FORBIDDEN minix.rs battery: rotation FAIL` (`round=2 pid=19 status=0x5a00`), `MISSING rotation ok`                                                           |
| 4  | each child reaped before the next is forked                    | default, fed, typed      | **nothing moved** — 269 of 269 as the files then stood. Three lines were added for it (below); against them the same log is `MISSING` all three               |
| 5a | `schedule_next` returns on an empty queue (I14)                | default, fed, typed      | 74 `MISSING`, `[idle] wake ok` among them; the boot stops after VFS's `cdev.deny ok` with the counter at 18 M — a blocked process re-issuing `RECEIVE`        |
| 5b | `clock::tick` acts on current while idling (I14)               | default, fed, typed      | `[idle] wake ok` **still prints**; 6 `MISSING`; the boot freezes after `hvc0 ok` and the log stops growing                                                    |
| 6  | `init` parks in a `PM_WAIT` loop                               | default, fed, typed      | **no check fails**; about 100,800 calls a second after `battery ok` where the tree makes under 20, a 1.89 MB log where it writes 48.8 kB                      |
| 7a | TTY: a scroll repaints nothing (6.7's mutation 7)              | default, fed, typed      | serial checks pass; three looks `FAIL screen row 36 is not in the serial log's console text`                                                                  |
| 7b | TTY: the screen is not given any `o` (chunk 4's mutation 9)    | default, fed, typed      | serial checks pass; three looks `FAIL screen row 0 is not in the serial log's console text: "minix.rs filei: mallc k"`                                        |
| 8a | one `-D` define renamed in `build.rs`                          | build                    | `--features boot-stubs` fails with `user_stub.S`'s own message; **the default build succeeds** — it never assembles the file                                  |
| 8b | stub A's second bad-pointer probe never traps                  | stubs, unfed             | `MISSING [efault] proc=A nr=16 call=1 va=0x800ff8`, 1 of 125                                                                                                  |
| 9  | `kbd wait` printed before the last round                       | default; stubs-on, typed | **nothing moved** in either: on a default boot `stdin ok` is 16 s behind the rotation, and under the stubs round 3's first console line came after the typing |
| 9c | `kbd wait` printed in the middle of the last round             | stubs-on, fed, typed     | three looks `FAIL typed row not on screen` — four `fileio` lines between the echoed letters; every serial line still printed                                  |

Mutations 2, 3, 7a and 7b are not caught by their crates' host tests, and 1 and 6 not by `init`'s.

**Added for mutation 4:** `[ksys SYS_FORK] parent=b nr=20 child_nr=24`, `… child_nr=25` and `[ksys
SYS_EXEC] target=26 name=fileio` are required of every full boot — `hello`, `bigprog` and `fileio`
in slots of their own while the first `worker` holds 23. They say the round's four were forked
before any was reaped, not that they ran at once: a zombie holds its slot.

**Left open.** The rest is not gated: a PID 1 that spins (mutation 6) passes every check, and only
the recorded rate shows it. Two of the three trace heads the fork-cycle lines sit in have no margin:
the six asserted forks are the whole `SYS_FORK` head, and the first worker's exit can be the sixth
of a stubs-on boot — the next fork added ahead of the rotation owes a raised constant
([`testing-and-markers.md`](../conventions/testing-and-markers.md#markers)). A battery that ends
after abandoning a round exits with a failing status and can leave that round's children behind as
zombies nobody reaps: PM has no reparenting ([chunk 8](#chunk-8-processes-from-c) lists it out of
scope and leaves it to chunk 10). The gate's promise of silence is exercised only when `kbd wait` is
wrong by half a round (9, 9c). A killed child under a waiting parent is silence until chunk 8. The
stubs boot is 90 s and checks eleven lines; a regression only stub pressure shows needs the hand-run
full boot. CI's runner has read none of the four timeouts. `README.md`'s `timeout 8` quick start
shows no kernel output on a machine where the banner is 8 s away; it was so before this chunk. The
plan's ledger has every ruling made past the spec.

## Chunk 7: Userland build pipeline

**Goal:** adding a C program is a directory and a manifest line, and it can be bigger than `hello`.

**Scope:**

- **Programs as data.** `kernel/build.rs` hard-codes `hello` and `fileio` through `build_c_program`,
  the flavour fallback and `build_rootfs`'s signature. Replace with one table (or a checked-in
  manifest file) of programs — name, sources, install path — that both flavours iterate. Multi-file
  programs: compile each source, link once. The SDK flavour is one `clang` call per program either
  way; the musl flavour needs the object loop.
- **The rootfs manifest.** `mkfs-mfs`'s `split_path` refuses anything deeper than `/<dir>/<name>`.
  Lift that, or record that Phase 7's layout is flat (`/bin`, `/etc`, `/dev` is not on disk) and
  leave it.
- **The image.** `ROOTFS_IMAGE_BLOCKS` 256 (1 MiB) and `ROOTFS_NINODES` 128 hold two programs at
  ~230–260 KB each plus the `/full` fixture's 62 files. A shell plus coreutils does not fit. Size
  the image from the manifest with headroom, and check what a larger blob costs the ramdisk backend
  — it is packed into the kernel ELF Limine reads from the ESP (chunk 9 may remove that cost).
- **`VFS_EXEC_MAX` (512 KiB since chunk 2 — a stopgap until this chunk; 256 KiB before).** The
  nightly bump alone took `fileio` past the old cap — see chunk 2's record — so the constant was
  doubled to keep the build green and the decision left here. Three ways out, cheapest first: strip
  the on-disk ELFs (~110 KB of `fileio` is `.symtab`/`.strtab`; keep the unstripped file in
  `target/` for `llvm-nm`); raise the stage buffer toward the kernel's own `MAX_IMAGE_BYTES` (4 MiB)
  at a `.bss` cost in VFS; or a streaming loader that reads the ELF from the file through grants in
  chunks, which is the real fix the last prep's Deferred table already names. The chunk measures a
  multi-call coreutils build before choosing — the right answer depends on that number.
- **One libc per process image, or one per program?** Every static binary carries its own stdio.
  Twenty-odd coreutils as one multi-call binary (the plan's stated choice) makes this moot; confirm
  it survives contact with the ceiling this chunk settles on.

**Proof:** a third C program, of two source files, built by both flavours, on the root filesystem
and run by the battery; a deliberately oversized program fails the **build** with the ceiling named,
not the boot. Three-boot matrix, since both flavours' build paths change.

**Out of scope:** a Rust `std` port; dynamic linking.

**Done (2026-12-22).** Spec:
[`2026-12-21-userland-build-pipeline-design.md`](../superpowers/specs/2026-12-21-userland-build-pipeline-design.md)
(decisions `U1`–`U9`, amended with what implementation found); plan and ledger:
[`2026-12-21-userland-build-pipeline.md`](../superpowers/plans/2026-12-21-userland-build-pipeline.md).
The working rules are in [`build-and-boot.md`](../conventions/build-and-boot.md) (adding a C
program, the stripped install), [`servers-and-drivers.md`](../conventions/servers-and-drivers.md)
and [`testing-and-markers.md`](../conventions/testing-and-markers.md) (the rotation of five, the
trace heads); how it works is in [the book](../../book/src/libc/overview.md#adding-a-c-program).

- **Programs are a table, and a program's sources are its directory.** `kernel/build.rs`'s
  `C_PROGRAMS` holds a name and an install path per program; the sources are every `*.c` directly in
  `userland/<name>/`, sorted. The flavour is decided once a build, and the warnings, the brand gate,
  the ceiling check, the `worker` fallback and the image's manifest all iterate the table. A
  checked-in manifest file was rejected: `build.rs` has no parser for one. The musl flavour compiles
  an object per source and links once; the SDK flavour is still one driver call. The two linker
  scripts, which were copies, are one: `userland/c-program.ld`.
- **The exec ceiling: measured, then strip.** A 37-applet multi-call stand-in written for the
  measurement links at 374,056 bytes in the musl flavour and strips to 236,208 — 45 % of
  `VFS_EXEC_MAX` — against roughly 130 KB an applet as separate binaries, so the plan's multi-call
  choice survives the ceiling with room. The installed file is therefore the **stripped** one
  (`target/<name>/<name>.stripped`, by the pinned toolchain's `llvm-strip`, in both flavours); the
  linked file stays beside it for `llvm-nm`. `VFS_EXEC_MAX` stays 512 KiB and is no longer a
  stopgap. Raising the buffer was rejected (VFS `.bss` for the whole run, to hold symbol tables
  nothing reads).
- **An oversized program fails the build.** The check is over every row's installed bytes and names
  the program, both sizes and `callnr::VFS_EXEC_MAX`; a 600 KiB array added to `args` stopped the
  build in both flavours.
- **The image is 512 blocks (2 MiB) and 256 inodes, still fixed.** Not sized from the manifest, for
  the reason the constant's comment gives: a content-sized image makes every size marker differ by
  flavour. The disk is 38 MiB (`capacity=77824`); the leak probe follows the block count, 512
  failing writes; the ramdisk blob grows the kernel ELF by the same 1 MiB. 4 MiB was rejected — it
  is the ramdisk window's limit with nothing left over.
- **The third program is `args`**, `main.c`, `print.c` and `print.h`, at `/bin/args`: it prints its
  argument vector and a number only both files together produce (`two-file ok sum=350`). It is the
  rotation's fifth entry, so a round is five programs and the battery prints `rotation ok rounds=3
  n=15`. Chunk 8 has its target for the three-argument proof.
- **The builtins rlib is the one cargo names** — chunk 2's unfixed item. With a decoy sorting last
  in the directory the link still took the reported file.
- **The rootfs stays one level deep.** `split_path` is unchanged; Phase 7's layout is `/bin` and
  `/etc`.

**Measured** (2026-12-22, one dev machine, QEMU 11.0.3, `nightly-2026-12-13`; bytes):

| Program                       | Linked, musl | Installed, musl | Linked, SDK | Installed, SDK |
| ----------------------------- | -----------: | --------------: | ----------: | -------------: |
| `hello`                       |      236,472 |         128,536 |      46,696 |         34,048 |
| `fileio`                      |      266,048 |         152,872 |      52,224 |         37,904 |
| `args`                        |      235,984 |         128,280 |      50,176 |         37,904 |
| `cu`, 37 applets (2026-12-21) |      374,056 |         236,208 |     187,320 |        140,808 |

The musl image has 379 free zones and 180 free inodes of its 512 blocks and 256. Before `args` was
added the three flavours left 412 (musl), 463 (SDK) and 476 (fallback) zones free and 181 inodes;
with `args` the fallback's image has 472 free zones and 180 free inodes (recounted 2026-12-22); the
SDK's was not recounted. The kernel ELF went from 4,254,384 bytes to 5,302,944.

**Observed.** Musl flavour, fed and typed where a full boot: disk and ramdisk 276 of 276 each with
both screen verdicts, the reboot 7 of 7, the stubs boot 125 of 125; an SDK-flavour disk boot 276
of 276. Marker totals, counted from the files: 150 expected and 113 forbidden in the common pair, 8
and 5 per backend. **The budget did not move**: `minix.rs init: battery ok` at 24.9, 25.0, 25.4 and
24.6 s into four disk boots and 24.7 s into a ramdisk boot, against 24.6 s three times at the merge
base `32db592`; no timeout changed. A hand-run stubs-on full boot reached the same line at 421.3 s
(364.6 s in chunk 6's record). The sysroot-absent fallback was built and, in the review's fix round
(2026-12-22), booted fed and typed: 258 of 276, exactly the eighteen `MISSING` lines
[`ci.md`](../conventions/ci.md#the-sdk-flavor-has-zero-ci-coverage) lists and no `FORBIDDEN` one,
`len=14904` on the three `src=grant` exec lines, `rotation ok rounds=3 n=15`, both screen verdicts.
The plan's ledger has the eight mutations — two of them honest "nothing moves" or "cannot show it
per program" rows.

**What it found that the scope above did not say:**

- **A fifth child moved a kernel constant.** `EXIT_TRACE_HEAD` is 7 (was 6): the first worker's exit
  is a required line and `args` is one more child that can exit ahead of it. The case is argued from
  construction — that exit was second in every default boot and fourth in the stubs-on full boot.
  `EXEC_TRACE_HEAD` stays 6 and is now exactly full, so the next exec added ahead of the rotation
  owes a raised constant, as the next fork already did
  ([`testing-and-markers.md`](../conventions/testing-and-markers.md#markers)).
- **`args`'s first line arrived in two writes**, with another process's text between them, in five
  boots of six, until the program made stdout fully buffered. A C program that prints a line from
  several conversions beside other writers will meet the same thing; `fileio` avoids it with one
  `write` a line.
- **Doubling the image broke a test that had stopped testing**: mkfs's two 600 KB files fit.

**Left for later chunks.** The **streaming exec loader** stays deferred, with a named trigger: a
stripped program within sight of `VFS_EXEC_MAX`. A program whose *memory* image passes the kernel's
`MAX_IMAGE_BYTES` (a large `.bss`) is refused at exec, at boot, not at build (ruling R6). The
**rootfs depth** is one function and its tests when a slice needs a deeper tree. **Hard links** in
`mkfs-mfs` — what a multi-call binary's applet names would be — were out of scope and are
[chunk 10](#chunk-10-phase-7-tracker--slicing-session)'s to place. **The battery is still a boot
module**, not on the root filesystem: this chunk's table installs C programs, so `/etc/rc` naming
the battery is also chunk 10's. Eight of the twelve fork slots are held at the battery's widest
point. The rulings made past the spec are in the plan, each with what it costs if wrong.

## Chunk 8: Processes from C

**Goal:** a C program can start another program with arguments and collect its status. This is the
"C can reach what the servers already do" chunk, one layer up from the last prep's chunk 5.

**Design and plan:** [the spec](../superpowers/specs/2026-12-23-processes-from-c-design.md) (P1–P10,
rulings R1–R11, and §7 for what the build corrected),
[the plan](../superpowers/plans/2026-12-23-processes-from-c.md) (its ledger and the rulings made
during the build), and the two hand-offs neither of which is executed from a minixrs session:
[the musl fork's](../superpowers/plans/2026-12-23-processes-from-c-musl.md) and
[the tooling repo's](../superpowers/plans/2026-12-23-processes-from-c-tooling.md).

**Scope** (as written before the design; where the design answered a question, the answer is in the
spec and is not restated here):

- **`argv` and `envp` through `exec`.** The design question of the chunk. `PM_EXEC` carries a
  64-byte inline path, and a user process has no grant table (a user process calling `SYS_SETGRANT`
  gets `ECALLDENIED` from the trap — the shared USER slot may not send to `SYSTEM` at all), so the
  MINIX shape — the caller builds the stack frame and PM copies it — needs either PM reading the
  caller's memory with `SYS_COPY`, which PM may already do, or user grants. The kernel's exec-stack
  builder caps the initial stack at `INITIAL_STACK_MAX` 256 bytes; that moves too. (This bullet said
  `EPERM` until the spec read the trap; the conclusion — no user grants — stood.)
- **musl cases** for `fork`/`clone`, `execve`, `wait4`, `getpid`/`getppid` and `kill`, onto PM.
- **PM, where a shell would trip on day one:** `wait` for a specific pid and `WNOHANG`; a killed
  child's status carries its signal (today it reads as exit 0); a kill wakes a parent already
  blocked in `wait` (today it does not — a hang, not a wrong answer); an unknown request is answered
  `ENOSYS` instead of dropped, which leaves the caller blocked for ever; `PM_KILL`. (This bullet
  said PM "alone" did not follow the always-reply rule. It was not alone: DS, SCHED and RS drop
  unknown requests too. PM was the only one of them a user process can reach, which is why it is the
  one this chunk changes — [Always reply](../conventions/servers-and-drivers.md#always-reply) says
  which server does what.)
- **`fork` duplicates descriptors — or does not, yet.** The last prep's M16 owes it. It needs the
  file-description layer (shared offsets) that pipes and redirects also need, which is Phase 7
  design. This chunk records the ruling: recommended **not here** — a child of this chunk's proof
  inherits the default row, as today, and chunk 10 slices the descriptor model whole. **Ruled (spec
  P8, R8, approved 2026-12-23): not here.** `fork` does not duplicate descriptors in this chunk, and
  orphans are not reparented; [chunk 10](#chunk-10-phase-7-tracker--slicing-session) owns both, and
  a shell slice cannot start without the first.
- **D8.** New PM request numbers and a changed `PM_EXEC` payload are C-reachable, so this is a
  deliberate ABI change with the fork commit and the submodule bump in the same PR, on the rules of
  [`abi.md`](../conventions/abi.md); then the tooling hand-off (SDK sysroot rebuild, the exported
  musl patch), as chunk 5 of the last prep did.

**Proof:** a C program on the root filesystem that forks, `execve`s a second C program with three
arguments and one environment variable, waits for it by pid and prints its exit status; and a second
child it kills, whose status names the signal. Through musl, not a probe in the battery. Since chunk
6 the kill-wakes-a-waiting-parent fix has two standing customers to re-test: `init`'s verdict on a
killed battery and the battery's on a killed rotation child, both silence today.

**Out of scope:** signal handlers, `SIGCHLD`, process groups, sessions, job control, orphan
reparenting to `init` (decide in chunk 10 whether the last is this cheap; it may belong here).

**Done (2026-12-23).** Spec, plan, ledger and the two hand-offs are linked above. The working rules
are in [`abi.md`](../conventions/abi.md) (the PM band, the argument block, the fork's half as a
hand-off), [`servers-and-drivers.md`](../conventions/servers-and-drivers.md),
[`kernel.md`](../conventions/kernel.md) and
[`testing-and-markers.md`](../conventions/testing-and-markers.md) (`spawn`'s markers); how it works
is in the book's [servers chapter](../../book/src/servers/overview.md#processes-from-c),
[C library chapter](../../book/src/libc/overview.md#processes) and
[syscall reference](../../book/src/reference/syscalls.md#the-sys_exec-initial-stack).

- **`exec` carries arguments, and the kernel reads them.** `PM_EXEC` names an argument block in the
  caller's memory — the argument strings, then the environment strings, each with its NUL — by
  address, length, `argc` and `envc`, in payload bytes no sender used; PM forwards them and
  `SYS_EXEC` copies the block from the caller's old address space into the new frame. No user
  grants. The frame is one page (`INITIAL_STACK_MAX` 4096, was 256), `E2BIG` past it; a zero length
  is the request as it was, and the legacy frame is byte-identical.
- **PM does what a shell needs on day one.** `PM_WAIT` takes a pid and `WNOHANG`; a killed child's
  status names its signal; a kill wakes a parent already blocked in `wait`; `PM_KILL` (`0x706`)
  exists, with `EPERM` for a boot server or `init`; an unknown request is answered `ENOSYS`. `init`
  and the battery print a `FAIL … killed sig=<n>` line where they were silent.
- **musl: seven cases onto PM** — `getpid`, `getppid`, `fork` (`clone` in `_Fork`'s shape),
  `execve`, `wait4`, `kill`, `tkill` — written by a separate session in the fork's checkout from the
  hand-off, as commit `24afbf01`, with two commits after it on the same branch; `external/musl` pins
  the last, `85289675`, in this PR. Its reported deviations from the hand-off: a `NULL` path is
  `EFAULT`; `wait4`'s `rusage` is zero-filled only for a reaped child (`24afbf01` filled it on any
  non-negative reply, `WNOHANG`'s 0 included; `8be55fd4` changed that); `execve` checks the path,
  then `E2BIG`, then `argc == 0` as `EINVAL`; the fork's `MINIXRS.md` gained a `vfork.s` row.
  `85289675` is comments and `MINIXRS.md` only, from an outside review of the fork's PR: which raw
  Linux `svc` sites a program links and which it runs (`pthread_create` and `clone()` do run
  `clone.s`'s, and fail only because the kernel refuses the malformed IPC call with `EBADCALL`).
- **The proof is `/bin/spawn`**, a fourth C program, run once by the battery after the rotation: it
  forks, checks `getppid`, `execve`s `/bin/args` with three arguments and one environment variable,
  waits for it by pid, polls a spinning child with `WNOHANG`, kills it and reads the signal from its
  status, then collects five refusals. `args` prints every argument it was given.
- **`fork` does not duplicate descriptors and orphans are not reparented** (ruled; chunk 10's).

**Measured** (2026-12-23, one dev machine, `nightly-2026-12-13`, musl flavour against the bumped
library; bytes). `spawn` links at 247,728 and installs at 136,288; `args` links at 240,080 and
installs at 132,376 (128,280 before the library had the process calls); `hello` and `fileio` install
at chunk 7's sizes. The musl image has 343 free zones and 179 free inodes; the SDK's and the
fallback's were not recounted, and `spawn` was not measured in the SDK flavour.

**Observed** (2026-12-23). Musl flavour (`MINIXRS_SDK=/nonexistent`), fed and typed where a full
boot: disk and ramdisk **296 of 296** each with both screen verdicts, the reboot 7 of 7, the stubs
boot 136 of 136, `tools/diff-backends.sh` clean, `tools/derive-fail-markers.sh` with 117 families
(305 variants) and none uncovered. Marker totals, counted from the files: 159 expected and 124
forbidden in the common pair, 8 and 5 per backend — nine expected and eleven forbidden more than
chunk 7's. The first boot of the passing C path printed `[exec] argc=4 envc=1 auxv=4 sp=0x3fffff40`,
`minix.rs args: argc=4 argv[0]=args argv[1]=one argv[2]=two argv[3]=three env[0]=MINIXRS_PROOF=1`,
`spawn: ppid ok`, `exited status=4`, `wnohang ok`, `killed sig=15`, `denials ok n=5` and `battery:
spawn ok`. Host tests: 1,744 passed, none failed; every run-locally gate of
[`ci.md`](../conventions/ci.md) green. No timeout changed, and `init: battery ok` was not re-timed.

- **The stubs-on full boot** (`--features boot-stubs`, fed, typed, `timeout 720`), owed because PM's
  dispatch changed ([Prologue ordering](../conventions/servers-and-drivers.md#prologue-ordering)):
  it fails `check-boot-log.sh disk` on exactly `MISSING [idle] wake ok`, the one permitted line, and
  passes `stubs` 136 of 136; every `spawn` line and `init: battery ok` are there. The screen check's
  first look passed 495 s in; `init: battery ok` itself was not timed (421.3 s in chunk 7's record,
  364.6 s in chunk 6's, each under `timeout 600`).
- **The flavour matrix**, disk boots, fed and typed. Row 2 (in-tree musl) is the 296 of 296 above.
  **Row 1 (the SDK) is red, and stays red until
  [the tooling hand-off](../superpowers/plans/2026-12-23-processes-from-c-tooling.md) rebuilds the
  SDK's sysroot**: its library is the one before this chunk (the build warning names
  `musl=ff8769aa…`), so the boot is 286 of 296 — eight `MISSING` (`[exec] argc=4 envc=1`, `args`'s
  four-argument line, `spawn`'s five, `battery: spawn ok`) and two `FORBIDDEN` (`minix.rs spawn:
  fork FAIL child=a errno=38`, `minix.rs battery: spawn FAIL status=0xa00`), everything else and the
  screen check passing. Row 3 (`target/musl-sysroot` moved aside too): 271 of 296, exactly the
  twenty-five `MISSING` lines [`ci.md`](../conventions/ci.md#the-sdk-flavor-has-zero-ci-coverage)
  lists — chunk 7's eighteen and seven of this chunk's — and no `FORBIDDEN` one, `len=14952` on the
  three `src=grant` lines, `rotation ok rounds=3 n=15`, `battery: spawn ok`, `fs.leak ok n=512`,
  both screen verdicts at look 1.
- **The mutations of the spec's §3**, each applied, observed and reverted:

| Mutation                              | Host tests                                                          | Boot                                                                                                                                                                                                                    |
| ------------------------------------- | ------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| The wake in `terminate` removed       | —                                                                   | the battery hangs at its first wait, the rotation's — earlier than `spawn`: fourteen markers missing, `rotation ok`, every `spawn` line, `kbd wait` and `init: battery ok` among them; its last line is `stdin ok n=15` |
| The signal dropped from the status    | more than eight `mproc` tests fail                                  | `minix.rs spawn: killed FAIL rc=20 errno=0 status=0x0`, `minix.rs battery: spawn FAIL status=0xf00`; `killed sig=15`, `denials ok` and `battery: spawn ok` missing                                                      |
| The pid match in the wake removed     | `a_parent_waiting_for_a_is_not_woken_by_b` fails                    | **nothing moves**: every `spawn` line prints; `spawn` never has two live children with a by-pid wait on the other                                                                                                       |
| The NUL-count check removed           | four `execstack` tests fail                                         | not run: unreachable from `spawn`                                                                                                                                                                                       |
| The `INITIAL_STACK_MAX` check removed | `a_frame_of_exactly_one_page_fits_and_one_byte_more_does_not` fails | not run: `spawn`'s `E2BIG` is refused in libc                                                                                                                                                                           |
| The `init` `EPERM` guard removed      | `kill_of_a_boot_server_or_init_is_eperm` fails                      | `minix.rs spawn: denials FAIL kill-init rc=0 errno=0`, `battery: spawn FAIL status=0x1000`; `denials ok` and `battery: spawn ok` missing. PM answered the kill of `init` with 0                                         |

The second boot was fed and typed; the third and the last were fed but **not typed**, so each also
lacks the three keyboard lines and `init: battery ok` — the battery waits at `kbd wait` for keys
that never come — and those four are not the mutation's doing. In particular the last boot's log
cannot show whether `init` died of the kill PM accepted: `init: battery ok` is missing from it
either way.

**What it found that the scope above did not say:**

- **The wake was already load-bearing before `spawn` runs.** The spec predicted that removing it
  would hang `spawn` at its kill; the battery never gets that far, because the rotation's first
  `wait` already depends on the same wake.
- **No boot marker holds the pid match in the wake.** Only the `mproc` host test does; a proof that
  would hold it at boot needs two live children and a wait for the one that does not die first.
- **A kernel change nobody asked for:** `EXEC_ARGS_TRACE_HEAD = 1` traces the first successful exec
  that carries a block, since `spawn`'s is about the eighteenth exec of the boot and `[exec] argc=4
  envc=1` would otherwise never print.
- **`denials ok`'s `E2BIG` proves the C library's bound, not the kernel's** — the kernel's refusals
  were held by `execstack`'s host tests alone, and `do_exec`'s own half of one by nothing, until the
  second review below.
- **DS, SCHED and RS drop unknown requests too**; only PM, the one a user process can reach, was
  changed.

**The second review** (2026-12-23, a fresh reader given the whole branch's diff, the fork's side
included): no blocker, one gap, fixed in the same PR. The kernel's refusal of a bad argument block —
the copy from the caller's old address space, the errno, the teardown of the fresh image — was run
by no boot, though any user process can send one. The battery's `exec.deny` grew from 8 probes to
**19**: eleven raw `PM_EXEC`s that name `worker` with a bad block, answered `EFAULT` (four),
`EINVAL` (four) and `E2BIG` (two), and one refusal repeated 256 times. All eleven answered as
written; no kernel defect was found. The marker grew in place, so the totals above are unchanged —
re-observed in the musl flavour: disk and ramdisk 296 of 296 with both screen verdicts, the reboot 7
of 7, the stubs boot 136 of 136, `diff-backends.sh` clean, 117 families and none uncovered. Rows 1
and 3 of the flavour matrix were **not** re-run; their counts stand by construction (the changed
line is the battery's, which links no C library). Mutations, on fed untyped disk boots:

| Mutation                                            | Boot                                                                                                                       |
| --------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| The teardown dropped from `do_exec`'s refused frame | `KERNEL PANIC … ASID space exhausted: 255 live address spaces` inside `block-leak`; 51 missing                             |
| That arm answering `OK`                             | `[diag vm] exec FAIL`, `[diag pm] exec.vm FAIL`; the battery blocked at its first block probe; 47 missing                  |
| `execstack`'s `argc < 1` refusal removed            | `argc-zero` succeeds: `[exec] argc=0 envc=1`, `minix.rs worker: stack FAIL`, `init: battery FAIL status=0x200`; 48 missing |
| `frame_from_block`'s `user_range_ok` gate removed   | **nothing moves**: the page walk answers `EFAULT` for a null, a past-the-top and a wrapping address on its own             |

Each count includes the four lines an untyped boot lacks. What the probes do not show is that the
block is read from the *old* address space: none of their addresses holds the block in the new one
either.

**Left open when this record was written.** The fork's `feature/chunk8-processes` is pushed and has
its own pull request, not yet merged into the fork's `minixrs` branch: a merge commit there keeps
the pinned commit reachable. The tooling hand-off (the SDK sysroot rebuild, the exported musl patch)
is unexecuted, which is row 1 above. The thirty-six rulings made past the spec are in the plan, each
with what it costs if wrong.

**Handed to chunk 10 by the build** (the plan's ledger, task 3, and the spec's P7):

- **A process forked into a dead parent's slot inherits that parent's orphans.** PM keys children on
  the parent's *slot*, not its pid, and has no reparenting; a characterisation test in `mproc` pins
  the behaviour so the fix is a visible edit.
- **Pids are reused at once.** A fork takes the highest current pid plus one, so a pid that has been
  reaped names a new process at the very next fork. "`kill` of a reaped pid is `ESRCH`" holds only
  until then — `spawn` orders its probes around it — and a shell that remembers a background job's
  pid can signal a stranger.
- **`posix_spawn` and `system` still fail, at `pipe2`.** The day pipes land they reach `__clone`,
  which in the fork is still a raw Linux trap past the shim (`src/thread/aarch64/clone.s`). Whoever
  slices pipes owns that file too.

## Chunk 9: The ramdisk ruling (H7), and the firmware-framebuffer boot

**Goal:** H7 kept the ramdisk root "for the whole phase" and left stopping to Phase 7. Decide it
before Phase 7 grows the root filesystem. A ruling for the user; the PR is whatever the ruling
costs.

**What keeping it costs.** The third CI boot (180 s of the job's 540 s of boots since chunk 6, which
made every boot short — it was 1200 s, about 20 of the job's then 90 minutes), its screen and
capture checks, `tools/diff-backends.sh` (275 lines), the ramdisk marker pair, MFS's fallback in
`root_device`, `qemu-run.sh`'s rootless image, the blob in the kernel ELF, the kernel's ramdisk map
and `GET_RAMDISK`, and `memory`'s BDEV half. Every Phase 7 slice that changes the root's contents
changes two backends, and the blob grows with the root.

**What removing it costs.** The second BDEV backend is what proves MFS does not depend on its block
driver (D3), and the fallback is the only boot of the virtio probe's refusal path. `memory` stays
either way — it serves `/dev/null` and `/dev/zero`.

**Recommended:** retire the ramdisk **root** — stop packing the blob, drop the fallback boot and
`diff-backends.sh` — and spend the freed CI boot on the path that has none: a `MINIXRS_FB=ramfb`
boot, which pays 6.10's "no CI boot covers the firmware framebuffer path". Keep `memory`'s BDEV code
only if a host test can hold it; otherwise delete it with its markers. If this is wrong, the cost is
the D3 proof, recoverable by reverting one PR while the code is fresh.

(This paragraph said the `ramfb` boot would pay 6.7 debts 2, 5 and 13 "with it". It does not, and
the design corrected it before any code
([R10](../superpowers/specs/2026-12-25-ramdisk-retirement-design.md#r10-what-the-ramfb-boot-pays-and-what-it-does-not)):
QEMU reports the framebuffer as a memory-map kind of its own, so the boot prints `usable=0` — the
carve is called and removes nothing. Debts 2 and 13 stay open with their owner, whoever first boots
on a machine that reports the framebuffer as usable RAM; debt 5, the 0x400 bytes past the
framebuffer, has no owner and is unchanged.)

The alternative — keep everything, add another boot — cost twenty minutes of CI when this was
written. Since chunk 6 it costs three: `qemu-smoke` already has a fourth boot (the demo stubs'), a
full boot's timeout is 180 s, and the job's limit is 60 minutes. The ruling should weigh the two
backends' upkeep, not the minutes.

**Also decided here: 6.4 debt 2**, the no-device state with no standing boot, which the tracker ties
to this question.

**Ruled** (the user's, 2026-12-25; everything above this line is the question as it was put).

1. **Retire the ramdisk root, and spend the freed boot on `ramfb`.**
2. **Delete `memory`'s block-device half; the no-device state gets no standing boot.** 6.4 debt 2
   closes by ruling: the state is held by `root::select`'s host tests and a hand-run boot recorded
   here.

**Done (2026-12-25).** Design and plan:
[the spec](../superpowers/specs/2026-12-25-ramdisk-retirement-design.md) (R1–R11, and §7 for what
the build corrected) and [the plan](../superpowers/plans/2026-12-25-ramdisk-retirement.md) (its
ledger, and the rulings made during the build). The working rules are in
[`kernel.md`](../conventions/kernel.md#the-retired-ramdisk-window-and-selector-64),
[`abi.md`](../conventions/abi.md),
[`servers-and-drivers.md`](../conventions/servers-and-drivers.md),
[`testing-and-markers.md`](../conventions/testing-and-markers.md#markers),
[`build-and-boot.md`](../conventions/build-and-boot.md) and [`ci.md`](../conventions/ci.md); how it
works now is in the book's
[servers chapter](../../book/src/servers/overview.md#choosing-the-root-device),
[drivers chapter](../../book/src/drivers/overview.md#the-bdev-protocol) and
[boot chapter](../../book/src/boot/overview.md#the-root-device).

- **One driver can serve the root, and no root is a failure.** `root::select` returns `vblk`'s
  endpoint or a `Refusal`. On a DS miss or any reply but `0` to its zero-length probe MFS prints
  `bdev.root FAIL vblk=absent` or `bdev.root FAIL vblk rc=<n>`, revokes the grant a refusing driver
  held, and keeps a `Blocks` that names no driver (`endpoint::NONE`) and no grant. It mounts nothing
  and goes on replying. The line is forbidden of every checked boot.
- **`memory` is a character driver.** `/dev/null` and `/dev/zero` and nothing else: no
  `SYS_GETINFO`, no kernel-built mapping, no self-check. A BDEV request is answered `ENOSYS`, the
  unknown-request arm.
- **The kernel packs, maps and answers nothing for a ramdisk.** `kernel/build.rs` still builds the
  image and writes `rootfs.img`, which `tools/mkimage` puts in the disk's root partition; the boot
  archive is eighteen ELFs again. The loader's ramdisk arm, the `[ramdisk]` line and `fill_ramdisk`
  are gone.
- **The ABI names are removed; the number and the address are retired, not freed.** `kernel-shared`
  lost `GET_RAMDISK`, `GETINFO_RAMDISK_VA_OFF`, `GETINFO_RAMDISK_LEN_OFF`, `BDEV_MINOR_RAMDISK`,
  `uspace::RAMDISK_WINDOW_BASE` / `_SIZE`, `RAMDISK_VA` and `com::ROOTFS_MODULE_NAME`. `SYS_GETINFO`
  selector 64 is answered `EINVAL` and kept as a private constant asserted unequal to every live
  selector; the whole L1 slot at 2 GiB is kept the same way, out of every live window's reach.
  `BDEV_MINOR_ROOT` is the literal 0. No existing value moved. None of the names was ever in a
  generated C header and the headers are byte-identical before and after, which is why this
  deliberate, source-incompatible ABI change touches one repository; it is in `CHANGELOG.md` under
  the unreleased version.
- **The marker sets are named for the machine.** Still ten files, five pairs: common, `gpu`,
  `ramfb`, the reboot's, the stubs'. The disk root's pair is folded into the common one and the
  ramdisk root's is deleted. `tools/check-boot-log.sh <gpu|ramfb|reboot|stubs>`; `disk` and
  `ramdisk` are refused by name.
- **CI's third boot is the firmware framebuffer's**: `MINIXRS_FB=ramfb MINIXRS_ROOT=disk`, 180 s,
  fed, typed, screen-checked and capture-checked like the first. The job is still four boots, 180 +
  90 + 180 + 90 s, under the same `timeout-minutes`. `tools/diff-backends.sh` and its self-test are
  deleted.
- **`MINIXRS_ROOT` is `disk`, `rootless` or `nodisk`**; `ramdisk` is refused, exit 64, before
  anything is built.

**Measured** (2026-12-25, one dev machine, in-tree musl; bytes). The kernel ELF went from 5,308,448
to 3,209,248 (2 MiB and 2,048 less) and the boot archive from 3,805,968 to 1,708,784 (2 MiB and 32
less); `rootfs.img` and `disk.img` are unchanged at 2,097,152 and 39,845,888. A boot allocates
**514** fewer frames, not the 512 the image took: every `ttbr0_pa` the log prints after `memory`'s
fell by `0x202000`. Two more is what one L2 and one L3 table for the retired slot cost; the two
frames were not identified individually. No required marker printed a frame count or a size, so
nothing was re-pinned.

**Observed** (2026-12-25; in-tree musl, `MINIXRS_SDK=/nonexistent`; every boot 60 s, fed and typed
where a full boot; each task's checks were run on the tree that task committed).

| At commit           | What ran                                                                                                                        | Result                                                                                                                                     |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| `17bb4267` (task 1) | the new sets against the two logs taken before any change                                                                       | the default machine's log passes `gpu` 296 of 296; the `ramfb` log passes `ramfb` 297 of 297; each fails the other's kind (below)          |
| `d31867b5` (task 2) | CI's step, its four boots in its order                                                                                          | `gpu` 296 of 296, `reboot` 7 of 7 (`persist gen=1`), `ramfb` 297 of 297 (`persist gen=0`), `stubs` 141 of 141                              |
| `9317670a` (task 3) | `gpu`, `reboot`, `ramfb`; the two no-root boots by hand                                                                         | 293 of 293, 7 of 7, 294 of 294; the two below                                                                                              |
| `74d703b0` (task 4) | `gpu`                                                                                                                           | 291 of 291; `dev.zero ok n=64`, `dev.null ok n=33`, `mem.ds ok ep=3` and `mem.deny ok n=5` unchanged                                       |
| `884b6887` (task 5) | `gpu`, `reboot`, `ramfb`, `stubs`; the workspace's host tests; the generated C headers against the copy taken before any change | **290 of 290**, 7 of 7 (`persist gen=1` after `gen=0`), **291 of 291**, **138 of 138**; 1,742 passed, 0 failed, 1 ignored; `diff -r` empty |

Both screen verdicts came at look 1 on every full boot (25 to 29 s after the dumper started), and
`check-netdump.py` printed `ok tx=1 rx=1` for both full boots' captures at task 2 — the `ramfb`
one's taken over the mapped transport. `tools/derive-fail-markers.sh` exited 0 with none uncovered
at tasks 1, 2, 3, 4 and 5: 117 families through task 3, 116 from task 4 (`[diag memory] ramdisk
FAIL` has no code left to print it). At task 5 `cargo fmt --all --check`, clippy on the workspace,
on MFS with `--features server` and on the kernel with and without `boot-stubs`, and rustdoc of the
five published crates under `-D warnings` were clean. Every `[as] <name> nr=<n>` line of the task-5
`gpu` and `ramfb` logs is identical to task 3's. Marker totals at the end, counted from the files:
157 expected and 124 forbidden in the common pair, 7 and 2 in `gpu`, 4 and 6 in `ramfb`, 3 and 4 for
the reboot, 11 and 1 for the stubs.

- **Each machine's set fails the other machine's log** (task 1, on the two logs taken before any
  change). A `ramfb` log under `gpu`: seven `MISSING` (`[fb] gpu …`, `vnet`'s and `vgpu`'s
  `access=devio` lines, `[dma] vgpu`, `vgpu`'s `virtio ok`, `scanout ok` and `flush ok`) and two
  `FORBIDDEN` (`[devmap] vnet`, `[diag vgpu] no device`). A default log under `ramfb`: three
  `MISSING` (`[fb] ok … usable=0`, `[devmap] vnet va=0x40001000 pa=0xa003000 intid=72`, `[diag vgpu]
  no device`) and six `FORBIDDEN` (`[fb] gpu`, `drv=vgpu`, `access=devio`, and `vgpu`'s three
  success lines).
- **The two boots with no root**, by hand at task 3, fed and not typed, 60 s each. Neither log holds
  a kernel panic; they are 20,955 and 20,469 bytes, growing only by the trace samplers once the
  battery is waiting. Neither log is in the tree.

  `MINIXRS_ROOT=rootless`, the disk without its root partition:

  ```text
  [diag vblk] root FAIL no root partition
  [diag mfs] bdev.root FAIL vblk rc=-6
  [diag vfs] fs.mount FAIL rc=-5
  ```

  `MINIXRS_ROOT=nodisk`, no virtio-mmio disk at all:

  ```text
  [diag vblk] no device
  [diag mfs] bdev.root FAIL vblk=absent
  [diag vfs] fs.mount FAIL rc=-5
  ```

  After its `bdev.root` line each prints the same: `mount FAIL rc=-5`, `bdev.tail FAIL rc=-5`,
  `bdev.partial FAIL prime rc=-5`, `bdev.minor FAIL read rc=-216` and nine `bdev.deny FAIL <name>
  rc=-216` — fourteen `[diag mfs]` failure lines with the first, between lines 192 and 205 of a
  351-line log and between 173 and 188 of a 345-line one — then VFS's `fs.mount FAIL rc=-5`,
  `exec.stage FAIL setup mount` and `fs.deny FAIL setup mount`. `init` prints `hello via VFS write`;
  the battery, which is in the boot archive, runs, prints a `FAIL` for each file proof and each exec
  (`rc=-5`), prints `dev.zero ok n=64` and `dev.null ok n=33`, and comes to rest at `kbd wait`.
  Against `gpu` the two logs are 63 missing and 21 forbidden, and 67 and 21.
- **The mutations**, each applied, observed and reverted:

| Mutation                                          | Host tests                                                  | Boot                                                                                                                                                                                                  |
| ------------------------------------------------- | ----------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `root::select` accepting any answer               | four of `root::tests`' seven fail (they were written first) | on `rootless`: no `bdev.root FAIL`; `bdev.ds ok name=vblk ep=11` after `vblk`'s `root FAIL`; the probes reach the driver — `bdev.minor absent minor=1 rc=-6`, six `bdev.deny FAIL` lines with `rc=-6` |
| Selector 64 re-admitted (`64 => fill_whoami(..)`) | none can see the kernel                                     | **nothing moves**: fed and not typed, the log lacks only the four lines every untyped boot lacks                                                                                                      |

**What is lost** (the spec's R9; the user ruled knowing it).

- **D3's proof.** Nothing now shows MFS behaving identically over two block drivers. Phase 6 showed
  it for eight slices; if retiring it was wrong, the cost is one revert while the code is fresh.
- **`vblk`'s refusal path has no standing boot** — `root FAIL no root partition`, `ENXIO` to every
  request, MFS's revoke of the grant it had issued. It was CI's third boot; it is hand-run under
  `rootless` now, and [6.4 debt 10](phase-6-virtio.md#open-debts-at-phase-6s-close) is wider by it.
- **`memory`'s BDEV paths and the kernel copy loop's tail-label proof**, with the code they proved.

**What it pays, and what it does not.** Paid: 6.10's "no CI boot covers the firmware framebuffer
path". Closed by ruling, not paid: 6.4 debt 2, and H7. Not paid: 6.7 debts 2, 5 and 13 (above). The
`ramfb` boot also gives `vnet`'s device-mapped transport a boot on every PR, which nothing had asked
for.

**What it found that the scope above did not say:**

- **A client of a boot with no root sees `EIO`, not `ENODEV`.** MFS answers `ENODEV` to every FS
  request but one: `FS_READSUPER` re-reads the superblock and answers `EIO`, and VFS sends it again
  before each open.
- **The no-root line is the first of fourteen, not the last line of the log.** MFS's device probes
  still run against a token that names no driver and each prints its `FAIL`; they were not collapsed
  into one line.
- **The machines differ in two ways, not one.** Without the GPU beside it the network card has its
  register page to itself and is mapped, so the `ramfb` pair also pins the probe's `drv=vnet`
  assignment and forbids `drv=vgpu` and `access=devio`.
- **The `ramfb` boot rebuilds `target/disk.img`**, as any plain disk boot does, so the reboot's
  place — second, straight after the boot whose image it needs — became load-bearing. The ramdisk
  boot it replaced wrote another file.
- **Nothing catches a kernel that answers selector 64 again.** No process asks for it, so no marker
  can notice, and the kernel has no host tests. What holds the number is the const assertion in
  `kernel-shared` against its reuse by a new selector, and review. A start-up probe requiring
  `EINVAL` for 64 would close it and was not added: it needs the retired number nameable outside
  `callnr.rs`.
- **`server-rt::bdev::validate_read` has no caller left.** It is a published crate's API and stays,
  held by its unit tests.
- **CI's first boot keeps `disk` in its file names** (`qemu-disk.log`, `fb-disk.*`, `net-disk.pcap`)
  though its check is `gpu`; the boot-scope filter never named the deleted script, so R11's edit
  there had nothing to do; and the install step now asks QEMU for `ramfb` by name.

**The definition of done, run at `a2af3163`** (in-tree musl, one run, the boots fed and typed):
`cargo fmt --all --check`, the workspace clippy, MFS's `--features server` clippy and the kernel's
with and without `boot-stubs` clean; 1,742 host tests passed, none failed; rustdoc of the five
published crates clean under `-D warnings`; DCO on 13 commits; `dprint check` and the link check
clean; `derive-fail-markers.sh` 116 families, none uncovered. `gpu` 290 of 290, the reboot 7 of 7,
`ramfb` 291 of 291, the stubs set 138 of 138, each full boot's screen check passing at look 1. The
generated C headers were byte-identical to the base's at `7bba9bb9`.

- **A stubs-on full boot** (`--features boot-stubs`, fed, typed, `timeout 720`) misses only `[idle]
  wake ok` of the `gpu` set, passes the stubs set 138 of 138, and its screen check passes at look 1,
  441 s in.
- **Row 3 of the flavour matrix** (`target/musl-sysroot` moved aside): 265 of 290, exactly the 25
  lines the C programs print, none forbidden; screen check passing.
- **`-device ramfb` dropped from the `ramfb` boot** (fed, not typed): `[fb] none` and `[diag tty] fb
  none rc=-2`, both forbidden, and `[fb] ok …`, `[devmap] tty fb …` and `[diag tty] fb ok …`
  missing, beside the four lines every untyped boot misses.

**The whole-branch review** (a fresh reader given the diff as a file) found no blocker and no defect
in the code, the marker files, the tools or the workflow: eight stale or false sentences, the
heaviest `kernel/build.rs`'s packing-order comment, which still gave MFS a lookup of `memory` and a
silent fallback. All are corrected in `c719b23c`, comments and prose only; the `gpu` boot was run
again after it.

**The outside review** (grok, read-only, the same diff; it booted nothing) found no blocker and no
major. Its three stale sentences are corrected in `ce9df19b`. Its one marker finding predates the
chunk and is fixed in `aeb8d07b`: the battery's `minix.rs rootfs: motd from MFS` was a substring of
`fileio`'s read line, and markers match by substring, so a battery that never printed the file
passed. `fileio` now prints `read ok n=31`; a battery that skips its motd write fails exactly that
marker, and the `gpu` and `ramfb` boots pass with the fix.

**Left open when this record was written.** The runner has not booted the `ramfb` machine: every
figure above is a dev machine's, and the workflow's comment says what to read on the first run. The
SDK flavour (row 1 of the matrix) is red until chunk 8's tooling hand-off runs, as it was before
this chunk, and was not run here. The rulings made past the spec are in the plan, each with what it
costs if wrong.

## Chunk 10: Phase 7 tracker + slicing session

**Outcome** (2026-12-25): [`phase-7-userland.md`](phase-7-userland.md) — locked decisions `J1…J14`
and slices 7.1–7.13. That file, not the table below, is what a Phase 7 slice follows. There is no
spec or plan file: the chunk is a design session and the tracker is its product. It departs from
what is written below in five ways, each the user's ruling in the session. **Signals go all the
way** — handlers, `SIGCHLD`, process groups and job control, in two slices — where the question
below leaned toward "do not wait". **Identity is real** — uids, gids and permission checks, with a
`login` that sets them — where it could have been a prompt. **Time has a wall clock**, the PL031.
**The shell and the tools are Rust**, not the C on musl recommended below and first chosen; the C
library is kept in step by a musl case and a C proof in each slice that adds a request a POSIX call
maps to. And **the phase is thirteen slices, not ten**: process identity and the capacity raise
(`NR_SERVED_PROCS` 32 → 64) are a slice of their own ahead of the shell, and job control and
identity each took one. The rest was ruled as recommended: the filp layer in VFS, pipes in PFS, the
working directory in VFS, the line discipline in TTY, a shell written here rather than ported. The
battery is installed on the root filesystem by the slice that brings `/etc/rc` (7.12), and every
debt this file handed to the chunk has a slice or a named deferral in that file's Debt assignment
table; the decisions made on the user's behalf are its Rulings to check.

**Goal:** [`../plan.md`](../plan.md)'s Phase 7 is three bullets and a milestone, and there is no
`docs/plans/phase-7-userland.md`. **This chunk gates starting Phase 7 proper.**

**Scope:** add `docs/plans/phase-7-userland.md` with locked decisions and a per-slice scope/proof
table, in the shape of [`phase-6-virtio.md`](phase-6-virtio.md), starting from "what the review
found" above and the debt list's Phase 7 group.

**Decisions the session must lock** (each with the alternative recorded):

- **The descriptor model.** A file-description (filp) layer in VFS with shared offsets, `fork`
  inheritance, `dup`/`dup2`, `O_CLOEXEC`, an exec notification to VFS, and `NR_FDS` (8 today). Chunk
  8 ruled that `fork` does not duplicate descriptors until this is sliced.
- **Process identity in PM** — the three things [chunk 8](#chunk-8-processes-from-c) handed over:
  orphan reparenting to `init` (and with it the slot-keyed child table, which hands a dead parent's
  orphans to the slot's next occupant), pid reuse (a reaped pid is given out at the next fork), and
  `__clone`'s raw trap in the fork, live for `posix_spawn` and `system` the day `pipe2` exists.
- **Pipes: PFS or VFS.** MINIX-authentic PFS in the reserved slot 8, or pipes inside VFS. PFS is a
  new boot server, a DS publisher (DS's margin is three keys), and a second FS-band peer for VFS.
- **The working directory.** In VFS (a per-process inode, `chdir`, relative lookup) or in libc (a
  string prepended in the shim). And `FS_PATH_MAX` 64.
- **The FS band's growth.** `stat`/`fstat` (which pays `SEEK_END`), `getdents`, `unlink`, `mkdir`,
  `rmdir`, `rename`, `chmod`; MFS's free-inode; directories past 7 blocks; device nodes as inodes or
  VFS's string table. All additive under D8, all C-reachable.
- **The line discipline** (6.5 debt 5, 6.8 debts 2, 3, 5 and 23): canonical mode, erase, EOF, `^C` →
  `SIGINT`, serial echo, and the `ioctl` (`TCGETS` at least) that makes `isatty` true — without
  which no prompt appears. In TTY, per H8.
- **Signals.** How far: default actions and `kill` only, or handlers (`sigaction`, a signal frame,
  `sigreturn`) and `SIGCHLD`. Job control ("background jobs" is in the plan's bullet) needs process
  groups and a controlling terminal; decide whether `&` means job control or just "do not wait".
- **Time.** `SYS_TIMES`, a sleep a user process can call (PM- or a clock-server-mediated alarm), and
  whether `date` gets a wall clock (PL031 on `virt`) or prints uptime.
- **Identity.** The milestone says "login". Decide whether Phase 7 has uids, `/etc/passwd` and
  permission checks, or a `login` that is a prompt.
- **The shell's language.** C on musl (it exercises the libc port, and is what the plan assumed) or
  Rust `no_std` on raw IPC (no `std` port exists). Recommended: C.
- **Capacity.** 12 fork slots, `MAX_REGIONS` 16 (14 live `mmap`s), eager-copy `fork` of a 64 KiB
  stack plus image on every command, `VFS_EXEC_MAX` after chunk 7, `TTY_INPUT_MAX` 256.
- **The debt list's Phase 7 group**, each assigned to a slice or explicitly deferred.

**Recommended decomposition** (adjust freely):

| Slice    | Goal                                                              | Observable proof                                                         |
| -------- | ----------------------------------------------------------------- | ------------------------------------------------------------------------ |
| **7.1**  | Descriptor model: filp layer, `fork` inheritance, `dup2`, cloexec | A child writes through an fd its parent opened; offsets are shared       |
| **7.2**  | Line discipline + `isatty`                                        | A typed line with a backspace arrives whole at `read(0)`; a prompt shows |
| **7.3**  | Working directory + `stat` + `getdents`                           | C `ls` of `/bin`; `cd` then a relative `open`                            |
| **7.4**  | The shell, part 1: prompt, `fork`/`exec`/`wait`, builtins         | A command typed over QMP runs and its output is on the screen            |
| **7.5**  | Pipes + redirects                                                 | `cat /etc/motd \| wc` and `echo hi > /tmp/x` from the shell              |
| **7.6**  | Namespace writes: `unlink`, `mkdir`, `rmdir`, `rename`            | `mkdir`, `cp`, `mv`, `rm` round trip; inode and zone counts return       |
| **7.7**  | Signals: `kill`, `^C`, `SIGCHLD`; background jobs                 | `^C` ends a running command and the shell survives                       |
| **7.8**  | Time: `sleep`, `date`, timestamps                                 | `sleep 1` returns; an mtime changes                                      |
| **7.9**  | `init` runs `/etc/rc`, respawns a getty; `login`                  | The boot ends at a login prompt; a killed shell comes back               |
| **7.10** | coreutils fill-out + scripts — **milestone**                      | A script on the root runs the plan's command list end to end             |

The battery chunk 6 produces runs from `/etc/rc` throughout, so each slice adds markers rather than
replacing them. It is a boot module today, exec'd by module name; `/etc/rc` naming it needs it on
the root filesystem or a rule that a bare name is a module. Chunk 7 did neither — its table installs
C programs — so the choice is this chunk's.

## Chunk 11: Limine, `v9.x` to the current major

**Done 2026-12-26.** Design: [the spec](../superpowers/specs/2026-12-26-limine-v12-design.md);
steps, mutations and rulings: [the plan](../superpowers/plans/2026-12-26-limine-v12.md).

**Goal:** the bootloader is a supported release. Chunk 2 recorded the pin and left it — the user's
ruling (2026-12-13) was to upgrade at the end of this prep, as a task of its own, so that a
bootloader change is never the second variable in another chunk's boot measurement.

**What this section said, and what was true.** It offered "staying on revision 2 under a newer
Limine" as the small change. There is no such option: Limine 11.0.0 dropped every aarch64 base
revision but 6, and the loader panics on a lower one. It also said to move the pin "to a commit of
the new major's binary branch"; since 12.0.0 there is none — binaries are release assets, and
`limine.h` ships only in the separate `limine-protocol` repository. The user's ruling (2026-12-26):
**v12.12.0 with base revision 6**, over v10.8.5 on revision 2 (the last line that allows it, with no
release since March) and over a kernel-only PR first.

**What landed:**

- **The pin** is v12.12.0's `limine-binary.tar.gz`, by tag and SHA-256, and `limine.h` from
  `limine-protocol` `877c2d4c` — the commit that release builds against — by SHA-256 too. Each is
  checked before anything is extracted. `tools/qemu-run.sh` runs the Makefile before every image
  build, and the Makefile checks the extracted `BOOTAA64.EFI` against its own hash every time —
  timestamps alone let a loader from another pin survive, which the whole-branch review found.
- **The kernel asks for base revision 6** and says what it got: `[limine] base revision 6 el=1` is a
  required marker, and any other revision or exception level is a panic.
- **`_start` enables FP/SIMD.** Revision 6 enters with `CPACR_EL1` = 0; the kernel is built with
  NEON and had been relying on the firmware's setting arriving untouched.
- **The kernel maps its own devices** (`kernel/src/arch/aarch64/kmmio.rs`). Revision 2's `[0, 4
  GiB)` direct map is gone, and the PL011, the GIC and the virtio-mmio slots were all reached
  through it. They are now 4 KiB Device pages the kernel installs in Limine's TTBR1 tree, at the
  same addresses, before the UART is touched. **This pays 6.10's debt** — the kernel touching device
  registers through a cacheable alias — which Phase 8 owned.
- **`tools/limine.conf` and `tools/mkimage` did not change.** The four keys the config uses still
  exist, and Limine 12's stricter GPT validation accepts the image as `mkimage` writes it.

**The order was the ruling's third option inside one PR.** v9.6.7 supports revision 3, which already
withholds the direct map, so the FP enable and the device mappings were built and proved under the
old loader first; the last code commit moved only the loader and the number 3 to 6.

**Proof.** The four boots at each step, in-tree musl, fed and typed: `gpu` 291 checks, `ramfb` 292,
reboot 7, stubs 138, each full boot failing the other's kind, both screens `typed=yes scrolled=yes`
at look 1. Eight mutations, each observed and reverted — three device rows removed, the FP enable
removed, the request put back to 2, the old loader under the new kernel, the recorded hash zeroed,
the table pool shrunk to two pages (the plan's ledger has what each printed). One has no proof: the
mapper's refusal to overwrite an occupied slot, which nothing on this machine can make it meet.

**Measured, v9.6.7 at revision 2 against v12.12.0 at revision 6** (2026-12-26, this machine):

| What                                          | Before                       | After                        |
| --------------------------------------------- | ---------------------------- | ---------------------------- |
| Memory-map entries                            | 48                           | 25 (`gpu`), 28 (`ramfb`)     |
| `MEMMAP_USABLE` regions (`MAX_REGIONS` = 16)  | 9                            | 10                           |
| Usable frames, `gpu`                          | 54533                        | 54526                        |
| Reserved entries below RAM (flash, the PL031) | 2, mapped by the blanket map | 2, unmapped                  |
| HHDM `L1[0]` (the first gibibyte)             | a 1 GiB block                | empty; the kernel's table    |
| Log bytes before the kernel's banner          | 3022 / 2683                  | 2761 / 2655                  |
| Screen check passes (look 1), `gpu` / `ramfb` | 27 s / 26 s                  | 25 s / 25 s                  |
| `[fb] ok …` line on `ramfb`                   | —                            | byte-identical               |
| `[mair] device attr_idx`, `gpu` / `ramfb`     | 1 / 2                        | 1 / 2                        |
| `TCR_EL1`                                     | `0x4a5102510`                | `0x4b5103510` (SH now Inner) |

No marker moved, and the boot budget is unchanged: the two full boots reach their screen verdict
within two seconds of where they did, on the fast side.

**What else moved in the tables Limine hands over**, read in its source and not measured here: since
12.9.1 none of Limine's mappings is global (every kernel and HHDM leaf is `nG`), and since 12.9.0
non-executable ones are `PXN` as well as `UXN`. Neither is a correctness change for this kernel. The
first has a cost nobody has measured: every kernel translation is now tagged with the current ASID,
so the `tlbi aside1` in `switch_ttbr0_with_asid` discards the kernel's own entries on each
address-space switch (`kmmio`'s device pages, which are global, excepted). The boot is no slower for
it. Owner: Phase 8, with a kernel-owned TTBR1 tree.

**Left as found:** x86_64 (Phase 8 picks up this pin; on x86 revisions 4 and 5 still exist); entry
at EL2, which revision 6 permits on a VHE core and the kernel refuses; a kernel-owned TTBR1 tree.
The CI runner has not booted this yet — its firmware, not this machine's, is what runs there.

---

## Sequencing: keep the battery until the shell is green

The rule the last prep applied to the ramdisk applies here to `init`. Until a shell can run the same
checks, the battery stays in the boot and its markers stay required; `/etc/rc` starts it, and a
Phase 7 slice that needs `init` to change does not get to delete a marker to make room. The bar
rises the same way too: once a slice proves something through the shell, the shell line becomes the
required marker.

## Capacity: what is already raised, and what is not

| Limit                                    | Value             | Note                                                                                                                      |
| ---------------------------------------- | ----------------- | ------------------------------------------------------------------------------------------------------------------------- |
| `NR_SERVED_PROCS`                        | 32                | Shared PM/VM/SCHED/VFS ceiling; 16 boot slots + 4 stub slots leave **12** fork slots; the battery holds 8 at its widest   |
| VM `MAX_REGIONS`                         | 16                | musl's shim caps a process at 14 live `mmap`s because of it                                                               |
| VFS `NR_FDS`                             | 8                 | 0/1/2 pre-opened; a shell holding a pipe and two redirects is at 7                                                        |
| `VFS_EXEC_MAX`                           | 512 KiB           | Bounds the installed, stripped file since chunk 7; the largest (`fileio`) is 152,872 B                                    |
| `FS_PATH_MAX` / `PM_EXEC_PATH_MAX`       | 64                | Absolute paths only                                                                                                       |
| `INITIAL_STACK_MAX` / `PM_EXEC_ARGS_MAX` | 4096 B (one page) | The whole exec frame — `argc`, `argv`, `envp`, auxv and the strings; `E2BIG` past it. 256 B until chunk 8                 |
| `USER_STACK_BYTES`                       | 64 KiB            | Copied eagerly on every `fork` (no CoW)                                                                                   |
| `ROOTFS_IMAGE_BLOCKS` / `ROOTFS_NINODES` | 512 (2 MiB) / 256 | Since chunk 7; 343 zones and 179 inodes free (musl, four C programs, chunk 8); 62 inodes are the `/full` fixture          |
| MFS max file / directory                 | ~4.03 MiB / 7 blk | No double-indirect; a directory holds 7 blocks of entries                                                                 |
| `TTY_INPUT_MAX`                          | 256               | Echo stops when 256 bytes sit unread; `init` drains it once the battery has ended                                         |
| DS `CAP`                                 | 16                | 13 in use; PFS or a clock server takes one each                                                                           |
| virtqueue depth                          | 8                 | One request in flight per driver; first felt by a `cp` of a large file                                                    |
| qemu-smoke                               | 4 boots, 60 min   | 180 + 90 + 180 + 90 s since chunk 6; a full boot rests ~25 s in locally. The third is the `ramfb` machine's since chunk 9 |

## Carried, still unpaid

- **The two unproven write-back orderings from Phase 5** — `do_trunc`'s write-back-then-free and
  `create`'s inode-before-dirent. The last prep handed them to Phase 6's block driver as the first
  place a fault-injecting BDEV could exist; Phase 6 did not build one
  ([`phase-6-virtio.md`](phase-6-virtio.md), slice 6.3). Phase 7's `unlink` and `mkdir` add two more
  multi-step FS operations with the same property. Owner: slice 7.7 (7.6 in the decomposition
  recommended above, before [`phase-7-userland.md`](phase-7-userland.md) renumbered it), which
  should build the injector rather than add a third and fourth unproven ordering.
- **The SDK-flavour CI job** (last prep, chunk 6) — still waiting on a Linux-hosted SDK build.
  Chunks 2, 6, 7 and 8 are each a mandatory local three-boot matrix because of it.
- **Chunk 5's cheap fixes** in [`phase-6-prep.md`](phase-6-prep.md)'s Deferred tables. Phase 7 makes
  three of them due: M16 (`fork` duplicates descriptors — slice 7.1), `SEEK_END` (an FS-band stat —
  slice 7.4), and the exec ceiling — **paid in chunk 7**: the installed ELFs are stripped, the cap
  stays 512 KiB, and the streaming loader stays deferred until a stripped program nears it.
  `set_brk` crossing live `mmap` regions and `munmap`'s per-page sweep become reachable by any user
  at a shell prompt; M17's per-process memory cap likewise. Chunk 10 assigns or defers each by name.
- **The SDK's image base, as documented, is not what the installed SDK does** (found by chunk 7's
  whole-branch review, 2026-12-22). `build_c_sdk`'s comment in `kernel/build.rs` and the
  [C library chapter](../../book/src/libc/overview.md) say the SDK's driver forces
  `--image-base=0x100000`; chunk 7's SDK-flavour disk boot traced `name=hello src=grant
  entry=0x201000 … len=34048 image_end=0x209000`, where the musl flavour's `hello` enters at
  `0x101000`. The boot passed 276 of 276, so nothing is broken, but the chapter's SDK paragraphs and
  that comment describe a driver that is not the one installed and need re-deriving against it.
  Owner: the tooling hand-off of chunk 8.

## Explicit non-goals for the pre-7 window

- Do **not** replace `init`'s battery and introduce a shell in one PR.
- Do **not** start the descriptor model, pipes, or the line discipline before chunk 10 has decided
  their shape — each is a design with a rejected alternative worth writing down.
- Do **not** reopen D8 for convenience. Chunk 8 is the one deliberate change in this window; batch
  the C-reachable numbers it needs into that PR.
- Do **not** harden drivers against hostile devices, add an IOMMU story, or touch the trust model —
  those debts are Phase 8's and stay there.
- Do **not** start a network band. `virtio-net` stays where 6.9 left it.

## Deferred: do not block Phase 7 on these

| Item                                                     | Why it can wait                                                                |
| -------------------------------------------------------- | ------------------------------------------------------------------------------ |
| Driver restart / exit (6.2 debt 1 and its group)         | No driver exits; RS still cannot start one                                     |
| Network stack, sockets (6.9's group)                     | No consumer; H10                                                               |
| Hostile-device hardening (6.5 d9, 6.6 d11, 6.8 d13, d21) | QEMU is the only device                                                        |
| Framebuffer as primary console (6.8 debt 1, K17)         | After Phase 8                                                                  |
| CoW `fork`                                               | Performance; revisit if chunk 10's capacity numbers say a pipeline is too slow |
| Lazy FP switching (M19), `mprotect`/guard pages (M4)     | Correct today, only slower or less guarded                                     |
| `SENDA`, indirect grants                                 | No consumer                                                                    |
| Colour, cursor addressing, an escape-sequence terminal   | A line-oriented shell needs none                                               |
| Dynamic linking; a Rust `std` port                       | Far future                                                                     |
| x86_64, PCI transport                                    | Phase 8                                                                        |
| The "proofs held by reading" group of the debt list      | Each names its own owner; none is on Phase 7's path except where noted above   |

---

## One-line summary

Phase 6 delivered a machine that boots from its own disk to a framebuffer console with a keyboard —
and one program, `init`, that is both PID 1 and the test suite, in a system where C can neither
start a process nor pass it an argument. Before Phase 7 writes a shell: make the documents true,
make the marker files honest and the console quiet, read the CI runner, move the battery out of
`init` so the boot can idle, teach the build to make more than `hello`, give C `fork`/`execve`/
`wait`, rule on the ramdisk — then slice the descriptor model, the line discipline, pipes and
signals in a design session, keeping the battery in the boot until the shell can run it.
