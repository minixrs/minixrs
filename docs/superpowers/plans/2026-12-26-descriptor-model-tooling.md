# The descriptor model — the tooling half (hand-off to `~/src/tooling`)

> **This plan is executed in a different repository, in a different session.** Nothing here is
> edited or applied from the minixrs session that wrote it. This file is the specification that
> session works from.

**Companion plans:** [`2026-12-26-descriptor-model.md`](./2026-12-26-descriptor-model.md) (minixrs)
and [`2026-12-26-descriptor-model-musl.md`](./2026-12-26-descriptor-model-musl.md) (the fork).\
**Spec:**
[`../specs/2026-12-26-descriptor-model-design.md`](../specs/2026-12-26-descriptor-model-design.md).\
**Precedent:** [`2026-12-23-processes-from-c-tooling.md`](./2026-12-23-processes-from-c-tooling.md),
whose steps this repeats.

## Why tooling has anything to do

The fork's shim gains three syscalls (`dup`, `dup3`, `fcntl`) and `callnr.h` gains four VFS request
numbers and four payload offsets. The SDK sysroot's `libc.a` and its installed `minixrs/*.h` predate
both, so an SDK-built `/bin/fds` answers `-ENOSYS` at its first `dup`. Until this plan runs, row 1
of the minixrs flavour matrix fails `fds`'s markers — loudly, not silently.

## Ordering

Run only after the fork branch is pushed and merged to `minixrs`, and the minixrs PR has landed: the
sysroot must be built from commits that exist on the remotes.

## The edits

1. **Rebuild the SDK sysroot** with `scripts/build-sysroot.sh` against the new fork commit and the
   minixrs commit that merged slice 7.1. `$MINIXRS_SDK/sysroot/.stamp` should then name both.
2. **Grep for pinned fork SHAs** (`85289675`) and move any that pin the fork.
3. **Export the musl patch**: `scripts/export-patches.sh musl` (expect one new patch).
4. **Run the verifiers**: `verify/check-driver.sh`, `check-brand.sh`, `check-image.sh`.

## Hand back

Report the new sysroot stamp. A minixrs session then re-runs matrix row 1 (the SDK flavour's boot)
and records the result in [`phase-7-userland.md`](../../plans/phase-7-userland.md).
