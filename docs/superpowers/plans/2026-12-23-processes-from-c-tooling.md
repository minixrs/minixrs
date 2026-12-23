# Processes from C — the tooling half (hand-off to `~/src/tooling`)

> **This plan is executed in a different repository, in a different session.** Nothing here is
> edited or applied from the minixrs session that wrote it. This file is the specification that
> session works from.

**Companion plans:** [`2026-12-23-processes-from-c.md`](./2026-12-23-processes-from-c.md) (minixrs)
and [`2026-12-23-processes-from-c-musl.md`](./2026-12-23-processes-from-c-musl.md) (the fork).\
**Spec:**
[`../specs/2026-12-23-processes-from-c-design.md`](../specs/2026-12-23-processes-from-c-design.md).\
**Precedent:**
[`2026-10-28-musl-syscall-surface-tooling.md`](./2026-10-28-musl-syscall-surface-tooling.md), whose
steps this repeats.

## Why tooling has anything to do

The fork's shim gains seven syscalls (`getpid`, `getppid`, `clone`-as-`fork`, `execve`, `wait4`,
`kill`, `tkill`) and `callnr.h` gains `PM_KILL` and a dozen payload offsets. The SDK sysroot's
`libc.a` and its installed `minixrs/*.h` predate both, so an SDK-built `/bin/spawn` either fails to
compile against the old header or answers `-ENOSYS`. Until this plan runs, row 1 of the minixrs
flavour matrix fails `spawn`'s markers — loudly, not silently.

## Ordering

Run only after the fork branch is pushed and merged to `minixrs`, and the minixrs PR has landed: the
sysroot must be built from commits that exist on the remotes.

## The edits

1. **Rebuild the SDK sysroot** with `scripts/build-sysroot.sh` against the new fork commit and the
   minixrs commit that merged chunk 8. `$MINIXRS_SDK/sysroot/.stamp` should then name both.
2. **Grep for pinned fork SHAs** (`4501ccf4`, `ff8769aa`) and move any that pin the fork.
3. **Export the musl patch**: `scripts/export-patches.sh musl` (expect a new `0003-*` beside 0001
   and 0002).
4. **Run the verifiers**: `verify/check-driver.sh`, `check-brand.sh`, `check-image.sh`.
5. **Settle the SDK's image base** (carried from chunk 7's whole-branch review). minixrs's
   `build_c_sdk` comment in `kernel/build.rs` and the book's C library chapter say the SDK's driver
   forces `--image-base=0x100000`; the installed SDK's `hello` enters at `0x201000`, and tooling's
   `scripts/build-musl.sh` header says that pin was dropped at P3d. Report which is intended. If the
   drop is, the minixrs comment and chapter are what is wrong, and a minixrs session corrects them
   from that report.

## Hand back

Report the new sysroot stamp. A minixrs session then re-runs matrix row 1 (the SDK flavour's disk
boot) and records the result in
[`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-8-processes-from-c).
