# Limine (vendored)

minix.rs uses the [Limine](https://github.com/limine-bootloader/limine) bootloader
(BSD 2-Clause License).

Run `make` here to download a pinned upstream release and extract:

- `dist/BOOTAA64.EFI` -- aarch64 UEFI bootloader, copied onto the EFI System
  Partition at `/EFI/BOOT/BOOTAA64.EFI` by `tools/qemu-run.sh`.
- `dist/limine.h` -- C header documenting the Limine boot protocol, from the
  separate `limine-protocol` repository at the commit the pinned release was
  built against. The Rust request structs in
  `kernel/src/arch/aarch64/limine.rs` are derived from this header; check here
  when adding a new request type.

The pin is `LIMINE_VERSION` and `LIMINE_PROTOCOL_COMMIT` in the Makefile, each
with a SHA-256 the download is checked against before anything is extracted.
`tools/qemu-run.sh` runs `make` here before every image build, and `make` re-checks the extracted
loader against its own hash each time.

The `dist/` directory is gitignored; no Limine artifacts are checked in.
