# Pre-Phase-7 chunk 3: publish the library crates — plan

Chunk 3 of [`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-3-publish-the-library-crates). The
design was approved in chat on 2026-12-19; there is no separate spec, so the chunk's own section in
the tracker is the scope and this file is the plan and the ledger.

## Global constraints

- No behaviour changes: manifests, doc comments, READMEs, workflows and documentation only.
- Nothing is published and nothing is pushed by this work. The tag is the user's.
- No manifest gains an email address.
- Every third-party action is SHA-pinned with the exact release in its comment.

## Rulings

| #  | Ruling                                                                                         | By             | If wrong                                                                                           |
| -- | ---------------------------------------------------------------------------------------------- | -------------- | -------------------------------------------------------------------------------------------------- |
| 1  | Publish by crates.io Trusted Publishing, not a new stored token                                | user           | A run stops at the first crate without its setting; fix the setting and re-run, or set a token     |
| 2  | `rootfs.rs` stays in the published `kernel-shared`                                             | recommendation | Removing it later is a breaking minor version                                                      |
| 3  | A `CHANGELOG.md`, pointer-style                                                                | recommendation | One file to delete                                                                                 |
| 4  | `cargo doc -D warnings` gate, as a step of the `clippy` job                                    | recommendation | One step to remove                                                                                 |
| 5  | docs.rs builds all five for `aarch64-unknown-none` only                                        | recommendation | Two manifest lines per crate; fixed by a patch release                                             |
| 6  | `rust-version = "1.88"`, not the designed 1.85 (ledger, task 1)                                | finding        | If the true floor is higher, an older stable fails in rustc, not at cargo's check; a patch release |
| 7  | An ABI-bump PR adds a changelog line and does **not** bump the crate version                   | this plan      | The registry and `main` disagree on a version between releases, as they already do                 |
| 8  | The chunk's box is checked by this PR though the tag follows the merge                         | the tracker    | The box says done while crates.io says `0.1.0`, until the tag is pushed                            |
| 9  | Rust 1.85–1.88 minimal toolchains were installed on the dev machine to read (6)                | this plan      | `rustup toolchain uninstall 1.85.0 1.86.0 1.87.0 1.88.0`                                           |
| 10 | The release run refuses a tag that does not name the manifests' version (ledger, review round) | this plan      | Delete six lines of `release.yml`                                                                  |

Rulings 2–5 were approved with the design. 6–10 were made during the work and are reported in the
final summary.

## Review focus

- `rust-lang/crates-io-auth-action`'s SHA is the commit `v1.0.6` names — re-resolve it.
- `release.yml` no longer reads any secret, and `id-token: write` is the only added permission.
- Every intra-workspace `version =` among the five says `0.2.0`; no unpublished crate's version
  moved.
- Each description and README claim is true of the source — the primitives `minixrs-ipc` exports,
  the modules `driver-rt` and `server-rt` hold, `forbid(unsafe_code)` in `server-rt`.
- `RELEASING.md` asserts about Trusted Publishing only what RFC 3691 or the action's own
  `action.yml` says: crates.io's documentation page is a script-rendered app and could not be read
  from here, so the token lifetime and the form's location are deliberately not stated.
- The `0.1.0` claims in `CHANGELOG.md` against the published tarballs.

## Tasks

1. **Manifests, READMEs, crate docs.** Proof: `cargo fmt --all --check`; clippy on the workspace and
   on the kernel; the five crates' tests; the five built and tested outside the workspace on stable.
2. **Workflows.** Trusted Publishing in `release.yml`; the rustdoc step in `ci.yml`. Proof:
   `actionlint`; the rustdoc command run locally. The publish itself has no proof before the tag.
3. **Documentation, trackers, the dry run, the sweep.** `RELEASING.md`, `CHANGELOG.md`, `abi.md`,
   `ci.md`, the slice workflow, both trackers. Proof: `dprint check`, `check-md-links.py`, the
   whole-chain `cargo package`.

## Ledger

- **Task 1.** The design said `rust-version = "1.85"`, edition 2024's floor, if stable built the
  crates. Stable does; 1.85 does not. Read by copying the five into a workspace of their own (the
  real one cannot be parsed by stable — the kernel manifest's `cargo-features`) and building with
  minimal toolchains: 1.85 and 1.86 fail on `is_multiple_of` (105 errors, all in `kernel-shared`),
  1.87 on one let-chain in `driver-rt`, 1.88 builds for the host and `aarch64-unknown-none` and
  passes 526 tests (175 + 290 + 61). Ruling 6. `rust-version` is set once in `[workspace.package]`
  and inherited by the five only.
- **Task 1.** The first draft of `kernel-shared`'s crate docs said `rootfs` "is not part of that
  ABI", which contradicts the module's own first line (a build-time to run-time ABI). Reworded to
  "outside that freeze".
- **Task 2.** `actionlint` reports four shellcheck `SC2094` notes in `ci.yml`'s `qemu-smoke` script.
  They are on `main` and not this chunk's; left.
- **Task 3.** The crates.io documentation page could not be read (it renders by script). The
  30-minute token lifetime and the settings path in the first draft of `RELEASING.md` were from
  memory, not a source, and were removed; the form's fields are cited to RFC 3691.
- **Task 3.** The secret `CARGO_REGISTRY_TOKEN` is still set on the repository and is now read by
  nothing. Deleting it is the user's (`gh secret delete`), and so is revoking the token on
  crates.io.
- **Verification** (2026-12-19, `nightly-2026-12-13`): `cargo fmt --all --check`; `cargo clippy
  --workspace --exclude minixrs-kernel --all-targets -- -D warnings`; `cargo clippy -p
  minixrs-kernel --target aarch64-unknown-none -- -D warnings`; the rustdoc gate's command; the five
  crates' tests; `dprint check`; `check-md-links.py`; the whole-chain `cargo package` — all green.
  **No boot was run:** no file a boot compiles changed but doc comments and manifest metadata.
- **Review round** (a fresh reviewer, given the diff as a file): no blocker; one major, seven minor,
  three nits; all eleven answered.
  - *Major:* `RELEASING.md`'s recovery from a part-way failure told the reader to re-run with an
    edited loop "on a branch", which a tag-triggered workflow cannot do. Fixed in the workflow
    rather than the prose: the loop now skips a crate whose version the registry already has (only
    an HTTP 200 skips), so the failed run is simply re-run. Its logic was run locally with the
    publish stubbed — `0.1.0` skips, `0.2.0` would publish. **Ruling 10:** the same step now refuses
    a tag that does not name the manifests' version. If wrong: a release whose tag is deliberately
    not `v<version>` is refused; delete six lines.
  - "A failure is at authentication, before anything is published" was an inference no source
    supports; reworded in the tracker and ruling 1, and `RELEASING.md` says to confirm all five
    settings before the tag.
  - The freeze point read "the end of Phase 5" in `kernel-shared`'s docs and "slice 5.6" elsewhere,
    and the changelog hung the errno renumber on "Phase 6's additive names". All three now say:
    frozen at 5.6, plus the additive names of every slice since.
  - The facade's README and crate docs still described `kernel_shared` by three parts.
  - `phase-6-virtio.md`'s "No doc gate" debt marked paid; the gate added to `ci.md`'s before-pushing
    list and the book's CI table; "the one run since" was two.
  - The dry-run table's compressed sizes move by 0.1 KiB with the commit hash cargo packs into
    `.cargo_vcs_info.json`; the tracker now says so.
  - **Left:** on stable 1.88 `kernel-shared` builds with two `dead_code` warnings (`uspace.rs`) that
    the pinned nightly does not raise. A registry user never sees them (cargo caps lints for
    dependencies); not chased here.
  - **Not checked by anyone:** `cargo publish`'s verify-build of `minixrs-ipc` on the x86_64 runner.
    The local dry run was on an aarch64 host; CI's `clippy` job does compile the non-aarch64 path.
- **Grok's review of PR #85** (2026-12-19): the workflow held on every point it checked; one bug and
  one suggestion, the same slip twice. `server-rt`'s README and the changelog said the crate holds
  "the validators" for both device bands. `server-rt::bdev` is a codec and a validator;
  `server-rt::cdev` is the parse alone, and its own module docs say validation stays in each driver.
  Both reworded; the manifest's `description` ("request parsers") was already right. The first fresh
  review had passed this claim against the module *list*, not the module docs.
