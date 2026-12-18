# Pre-Phase-7 chunk 2: dependency and toolchain refresh — plan

Chunk 2 of
[`phase-7-prep.md`](../../plans/phase-7-prep.md#chunk-2-dependency-and-toolchain-refresh). The
design was approved in chat on 2026-12-13; there is no separate spec, so the chunk's own section in
the tracker is the scope and this file is the plan and the ledger.

## Global constraints

- No code change beyond what a new lint or a renamed unstable feature forces. A new lint is fixed,
  not allowed. **Broken once, by the user's ruling:** the `VFS_EXEC_MAX` raise (ledger, task 2).
- Every third-party action stays SHA-pinned with a version comment; the comment names the exact
  release the SHA is, not a floating major.
- A dprint reflow is a commit of its own, proved content-free by the non-whitespace character
  sequence. **As it turned out, not quite content-free:** two `__…__` spans became `**…**` (ledger,
  task 6); every other character is unchanged.
- Out of scope, per the tracker: a Rust edition change, replacing a dependency, a musl rebase,
  anything in the tooling repository, and — by ruling 2 below — a Limine major.
- Nothing is pushed. Each task ends in a signed, signed-off commit.

## Rulings

| # | Ruling                                                                                         | By             | If wrong                                                                                 |
| - | ---------------------------------------------------------------------------------------------- | -------------- | ---------------------------------------------------------------------------------------- |
| 1 | Add Dependabot: `cargo` and `github-actions`, monthly, one grouped PR per ecosystem            | user           | Delete `.github/dependabot.yml`; until then, about two 45-minute CI runs a month         |
| 2 | Limine stays on `v9.x-binary` here; the major upgrade is its own chunk at the end of this prep | user           | None here — the new chunk (11) carries it                                                |
| 3 | Take every action major (`checkout` 7, `upload-artifact` 7, `download-artifact` 8, `cache` 6)  | recommendation | CI is the only test; a break shows on the first push and is a one-line revert per action |
| 4 | Take dprint CLI 0.67.1 and the markdown plugin 0.31.1                                          | recommendation | Revert two commits (the bump and its reflow)                                             |
| 5 | Pin the four `install-action` tools to exact versions                                          | recommendation | Dependabot does not bump a `tool:` input, so these move by hand; un-pin by dropping `@…` |
| 6 | No `cargo doc -D warnings` gate                                                                | chunk 1        | Chunk 3 or Phase 9 owns it                                                               |

Rulings 3–6 were put to the user as recommendations with the design and were not contested; they are
reported again in the final summary.

## Review focus

- Each action SHA is the commit its version comment names — re-resolve independently, do not trust
  the diff.
- `DPRINT_SHA256` was computed from downloaded bytes and is the x86_64-linux-gnu asset's.
- The reflow commit changes no non-whitespace character.
- No `#[allow]` was added for a lint the new nightly introduced.
- The budget and size figures were read in the musl flavour (`len=` on the `SYS_EXEC … name=hello`
  line), at the merge base and at the tip, the same day, in the main checkout.
- Every prose copy of an old pin (`nightly-2026-10-01`, `0.5.3`, `0.24.0`, `0.57.4`, `v6.0.3`) is
  either updated or is dated history.

## Tasks

1. **Baseline at the merge base** (`6206690`): sizes of the kernel ELF, `hello`, `fileio`; one fed,
   typed musl-flavour disk boot at 600 s with the last required marker's position. No commit.
2. **Nightly.** `rust-toolchain.toml` to the newest dated nightly carrying every listed component
   plus `miri`. Proof: `cargo fmt --all --check`; the four clippy invocations of `ci.md`, one kernel
   one with `MINIXRS_SDK=/nonexistent`; the host tests.
3. **Crates.** `cargo update`; read `cc`'s changelog from 1.2.63 for aarch64/assembler flag changes.
   Proof: `cargo deny check`, `cargo audit`, the kernel build.
4. **Actions.** Re-resolve every `uses:` in `ci.yml`, `docs.yml`, `release.yml`; read each major's
   notes for changed inputs. Proof: `actionlint` if installed; the SHAs re-read from the API.
5. **Floating tools.** Pin `cargo-audit`, `cargo-deny`, `cargo-geiger`, `cargo-llvm-cov`.
6. **Doc tools.** mdBook (workflow and the `mdbook-preview` skill); dprint CLI and plugin; the
   reflow, if any, as its own commit. Proof: `dprint check`, `check-md-links.py`, `mdbook build`.
7. **Dependabot** (ruling 1).
8. **Proof.** The three-boot matrix (SDK, musl, worker); the disk, reboot and ramdisk boots with
   both screen verdicts, `diff-backends.sh` and the capture check; the budget and the sizes re-read.
9. **Records and close.** The tracker's chunk 2 record (pins before and after, sizes, budget, the
   Limine commit, the musl answer, the tooling hand-off note), the new Limine chunk, both boxes, the
   conventions that name a pin, the stale-claim sweep, a fresh review of the diff.

## Ledger

- **Task 1.** Baseline at `6206690`: kernel 4,157,736 B, `hello` 234,280, `fileio` 259,752; disk
  boot 241/241, last required marker 54.70% of 600 s.
- **Tasks 4, 5.** Actions re-pinned (SHAs from the API by tag); majors' notes read; `actionlint`
  reports only the known SC2094. Four tools pinned.
- **Task 7, widened.** Dependabot's commits fail `dco` (author noreply address, sign-off
  `support@github.com` — read off a real Dependabot commit) and its runs get no `SONAR_TOKEN`.
  **Decision:** a narrow exception in `check-dco.sh` and a skip in `sonar`, since a Dependabot whose
  every PR is red is not what was asked for. Watched in a scratch repository: bot shape FAIL → PASS;
  three impostor shapes FAIL before and after. If wrong: revert one commit; Dependabot PRs go red.
- **Task 6.** dprint 0.67.1 + plugin 0.31.1 reflow six files; two `__…__` spans became `**…**`, the
  only non-whitespace change in any tracked markdown file. mdBook 0.5.4 builds clean.
- **Task 2.** `nightly-2026-12-13`. The kernel build then failed: `fileio` 266,048 > `VFS_EXEC_MAX`.
  Root cause by four relinks (old/new `rust-lld` × old/new `compiler_builtins`): the rlib. **The
  user's ruling:** raise the constant to 512 KiB; chunk 7 decides the rest. Test changed first and
  seen failing. This is outside the plan's first constraint and is recorded as such.
- **Task 2, lints.** `new_instead_of_clear` (suggestion would not compile; `mem::take`);
  `missing_lints_inheritance` ×9; `unused_dependencies` — **decision:** remove `cc` and the
  placeholder `pfs`'s three, as the fix a new lint asks for, not as "replacing a dependency". If
  wrong: one line each to restore. `redundant_homepage` left for chunk 3.
- **Task 3.** `cargo update`; `cargo deny check` and `cargo audit` clean (local `cargo-deny` is
  0.20.2, CI's is now 0.22.3). `cc`'s changelog was read before it turned out to be unused.
- **Task 8.** Results in the tracker's record. All three rows as designed.
- **Not done:** `find_compiler_builtins`' pick-by-sort — recorded for chunk 7. Local `cargo miri`
  under the new nightly — the job is advisory and takes over an hour; CI's run is the reading.
- **Review round.** A fresh reviewer, given the diff as a file: no blocker, no major. Fixed: the cap
  test's name and comments (`fileio`, not `hello`; the SDK `fileio` is ~52 KB), three size comments
  the new numbers falsified, the `sonar` condition's stray indent, chunk 11's place in the order,
  and this plan's two constraints that did not survive the work. Recorded, not fixed: Dependabot's
  `cargo` updater against the kernel's `cargo-features` manifest — unproved until its first run. Not
  re-booted after the round: it changed comments, a test's name and one workflow line.
- **PR review (Grok, #83).** The `sonar` skip for Dependabot was wrong: `main` requires both the
  `SonarCloud` job and the `SonarCloud Code Analysis` check the app posts (read from the branch
  protection API), and a skipped job never posts the second, so a Dependabot PR would wait for ever.
  **Decision:** drop the actor exclusion and store `SONAR_TOKEN` as a Dependabot secret, instead of
  removing the app check from the required list, which would stop gating human PRs on the quality
  gate. If wrong: restore one condition. Until the secret is set, a Dependabot PR's `sonar` job
  fails instead of waiting; it was unmergeable either way.
- **Secretless `sonar` (the user's ruling, 2026-12-17), superseding the Dependabot secret above.**
  The secret was never stored. Instead the job takes `id-token: write` and
  `SonarSource/sonarqube-auth-action` v1.2.0 mints a 30-minute token by OIDC; the organisation
  toggle was already on. `SONAR_TOKEN` leaves the workflow, and the Actions secret can be deleted
  and its token revoked after one green run. **Unproved:** Sonar's documentation is silent on
  Dependabot, so whether its runs are granted the OIDC token is read off its first PR. If wrong:
  that PR's `sonar` job fails at the auth step; revert one commit and store the Dependabot secret.
