# Changelog

One entry per crates.io release of the five library crates — `minixrs-kernel-shared`, `minixrs-ipc`,
`minixrs-server-rt`, `minixrs-driver-rt` and the `minixrs` facade — which share one version. An
entry says what the release is and points at the tracker that holds the detail; it does not restate
it. [`RELEASING.md`](RELEASING.md) has the process and
[`docs/conventions/abi.md`](docs/conventions/abi.md#crate-versions-and-the-abi) what a version means
for the ABI.

## Unreleased

No ABI change yet; a PR that deliberately changes the ABI adds a line here. One additive name so
far, off the frozen surface:

- **`minixrs-kernel-shared`** gains `execstack::BATTERY_PASS` (pre-Phase-7 chunk 6): the exit status
  by which the boot's proof battery tells `init` it ran to its end. It is a test-only sentinel
  between two userland programs, like `EXEC_STACK_PROBE_PASS` beside it — no part of `Message`, the
  call numbers, the endpoints or the errnos, and in no generated C header. Detail:
  [`phase-7-prep.md`](docs/plans/phase-7-prep.md#chunk-6-the-proof-battery-out-of-init-the-default-boot-idles).

## 0.2.0

The system as Phase 6 shipped it: the first release since Phase 3, and breaking in all five crates.

- **`minixrs-kernel-shared`** is the ABI frozen at slice 5.6 (decision D8) plus the additive names
  of every slice since, through Phase 6. New since `0.1.0`: the errno renumber, grants, the
  file-system, block- and character-device request bands, and the IRQ, virtio, input and framebuffer
  shapes. Phases 4 to 6: [`phase-4-servers.md`](docs/plans/phase-4-servers.md),
  [`phase-5-musl-fs.md`](docs/plans/phase-5-musl-fs.md),
  [`phase-6-virtio.md`](docs/plans/phase-6-virtio.md).
- **`minixrs-driver-rt`** is a driver runtime where `0.1.0` was a placeholder: virtio transports,
  split virtqueues, typed DMA handles, IRQ lines, a GPT parser.
- **`minixrs-server-rt`** was one file; it is now the SEF loop with the kernel-call wrappers, DS
  naming, the grant pool, the block-device request validator and the character-device request codec.
- **`minixrs-ipc`** adds `SENDNB` and `NOTIFY` to `0.1.0`'s three primitives.
- All five declare `rust-version = "1.88"`, build their docs.rs pages for `aarch64-unknown-none`,
  and name `https://minix.rs` as their homepage.

## 0.1.0

The first release, cut inside Phase 3 to claim the names.
