# CI gates

What runs on every PR, which gates block, and what to run locally before pushing. See
[`build-and-boot.md`](./build-and-boot.md) for the commands themselves.

`.github/workflows/ci.yml` runs on every PR and on pushes to `main`. It has thirteen jobs: eleven
gates, listed here, plus two that are not gates of their own — `boot-scope`, the docs-only
classifier `qemu-smoke` waits on (below), and `sonar`. The eleven gates run in parallel — `fmt`,
`clippy`, `clippy-kernel` (aarch64 kernel lint + compile), `c-headers` (regenerate + `clang
-fsyntax-only` the generated C ABI headers), `audit` (cargo-audit), `deny` (cargo-deny, config in
`deny.toml`), `dco` (DCO sign-off, PR-only), `geiger`, `miri`, `qemu-smoke` (aarch64 QEMU boot
smoke), `coverage` (cargo-llvm-cov → `lcov.info`) — then a `sonar` job feeds the LCOV report to
SonarQube Cloud (org `minixrs`, project `minixrs_minixrs`, config in `sonar-project.properties`).
The Sonar scan auto-detects PR vs branch: PRs get decoration, `main` pushes refresh the
whole-project picture.

- The `fmt` job is **four** gates, not one: `cargo fmt --all --check`, `dprint check` (markdown
  formatting — see [`docs-and-workflow.md`](./docs-and-workflow.md#markdown-formatting)),
  `tools/check-md-links.py` (every relative markdown link resolves to a file, and every `#fragment`
  to a heading that really renders to that anchor), and, since slice 6.9, `python3 -I
  tools/check-netdump.py --self-test` — the self-test of the capture checker `qemu-smoke` runs on
  each full boot's capture (the capture bullet below). All four block. They live in one job because
  none of them needs a build, and the job keeps the CI name `rustfmt` because that is the name
  branch protection requires — rename it only together with the protection rule.
- **dprint is installed by checksum-verified download, never `curl … | sh`.** The workflow pins the
  CLI version *and* the SHA-256 of the release asset, alongside the plugin checksum already pinned
  in `dprint.json` — the plugin checksum does not constrain how a floating CLI resolves config.
  `DPRINT_SHA256` was computed from the downloaded bytes, not copied from the publisher's
  `SHASUMS256.txt`: taking the digest from the same server as the artifact verifies nothing. Bump
  the two together, and keep `--proto '=https' --proto-redir '=https'` on the `curl` — a release
  asset redirects to an object store, and only `--proto-redir` constrains the redirect
- **The link checker self-tests before it runs.** `tools/check-md-links.py --self-test` asserts the
  check *fails* on each breakage it exists to catch — missing file, missing anchor,
  underscore-bearing anchors, a link reflowed across two lines, headings inside fences. A gate
  nobody has watched fail reads as coverage without being any, so the assertion is that it breaks,
  not that it passes. `tools/check-netdump.py --self-test` runs in the same step, right after it
  (slice 6.9), for the same reason: its 20 capture cases build captures in memory, and each wrong
  one must fail *for its own reason* — the case checks the `FAIL` line's `tx:`, `rx:` or `capture:`
  prefix, so a check that fails for the wrong reason is caught too. In `fmt` rather than
  `qemu-smoke`, it also runs on docs-only PRs, which skip the boot
- Only `geiger` and `miri` are **advisory** (`continue-on-error`); the other nine block. miri only
  covers the host-testable crates — the `-p` list in the `miri` job of `.github/workflows/ci.yml` is
  the authority, and `minixrs-driver-rt` joined it in 6.2 because its MMIO and shared-memory code
  (`mmio.rs`, and `dma.rs` since 6.3, driven by the virtqueue's tests) are the `unsafe` Miri is for
  — while `minixrs-ipc` stays out, having inline asm. Since slice 6.6 `driver-rt` also holds the
  CDEV validators and read plan that `minixrs-tty` used to own, so those tests run under Miri there;
  `minixrs-tty` stays on the list for its ring and its line's phases. `minixrs-virtio-console` is
  not on it, like `minixrs-virtio-blk` and, since slice 6.8, `minixrs-virtio-input`: the tested half
  of each is safe code and its `unsafe` is behind MMIO — in `virtio-input` the two `driver-rt`
  constructors in `main.rs` and nothing else. `minixrs-virtio-net` **is** on it (slice 6.9), though
  its own `unsafe` is the same two constructors: its tests lay its DMA pages out over `driver-rt`'s
  virtqueue and drive that queue's `unsafe` ring accesses, and its test helper frees the pages it
  takes (where `virtio-input`'s leaks them), so Miri's leak check passes. Its 54 tests took 7.5 s of
  wall clock under Miri on a dev machine (2026-12-05). `minixrs-virtio-gpu` (slice 6.10) is on it
  for the same reason — its tests lay its control queue and command slots out over `driver-rt`'s DMA
  region on freed host pages — at 3.5 s for 33 tests (2026-12-06). The byte-wide configuration
  accessors 6.8 added are `driver-rt`'s, so their tests run under Miri with the rest of that
  crate's. `geiger`'s per-package sweep filters out `minixrs-kernel` (it can't host-build)
- The `clippy` job runs a **second `run:` step**, `cargo clippy -p minixrs-mfs --features server
  --all-targets -- -D warnings`, and it blocks like the first. It exists because `fs/mfs`'s
  `[[bin]]` carries `required-features = ["server"]`, so `main.rs` is **invisible to every other CI
  job** — clippy `--all-targets`, miri and llvm-cov all skip it without that feature. This step is
  the mitigation: without it the only thing in CI that compiles `fs/mfs/src/main.rs` at all is the
  `qemu-smoke` boot, which reports a lint failure as a mysterious build-script panic
- The `clippy` job's **third step** is not clippy: `cargo doc --no-deps --target
  aarch64-unknown-none` over the five published crates with `RUSTDOCFLAGS=-D warnings` (phase-7-prep
  chunk 3). It blocks. A broken intra-doc link in a published crate is otherwise found by docs.rs,
  after a publish that cannot be undone; the target is the one each crate's
  `[package.metadata.docs.rs]` names. Run it locally before pushing a change to any of the five
- `dco` runs `tools/check-dco.sh <base>..<head>` and is **PR-only** (`if: github.event_name ==
  'pull_request'`): a push to `main` lands a GitHub merge commit, which by design has no sign-off,
  and the authored commits under it were already checked on their own PR. It needs `fetch-depth: 0`
  — the default shallow clone has neither endpoint of the range — and passes the two SHAs through
  `env:` rather than `${{ }}`-interpolating them into the `run:` (the standard expression-injection
  guard, kept even though these fields are hex). An **empty range is a failure, not a pass**: zero
  authored commits means the range was computed wrong, and a gate that greens on a broken range is
  worse than none. The script is bash 3.2-clean (no `mapfile`, no `${var,,}`) so it runs on a stock
  macOS `/bin/bash` before you push, not just on CI's bash 5
- `qemu-smoke` checks out **submodules recursively** and runs `tools/build-musl.sh` before `cargo
  kernel-aarch64` (slice 5.6), with `target/musl-sysroot` cached on the submodule's resolved
  commit + `rust-toolchain.toml`/`build-musl.sh` — keyed on the *commit*, not a tracked file,
  because the port branch is force-pushed on rebase and `external/musl/VERSION` would not move.
  Without the recursive checkout the job silently tests the `worker`-as-`hello` fallback
- **Which `hello` flavor a job builds is decided by whether it builds the musl sysroot**:
  `qemu-smoke` does, so it builds **`musl`** — which is why that flavor is a real dependency rather
  than a fallback, since `tests/qemu-boot.expected` requires the C programs' markers.
  `clippy-kernel` does not, so it builds **`worker`**. No job builds the SDK flavor at all — see
  [The SDK flavor has zero CI coverage](#the-sdk-flavor-has-zero-ci-coverage) below for what that
  costs and the local mitigation
- **`qemu-smoke` skips on docs-only PRs.** A `boot-scope` job runs `tools/boot-relevant.sh` on the
  PR's three-dot range and the boot runs only if something outside the skip list changed — the
  script names what is *safe to skip* (`*.md`, `book/`, `docs/`, `.entire/`, `.claude/`,
  `dprint.json`, `LICENSE`, `docs.yml`) and everything else boots, renames split so a file moved
  into `docs/` still counts its old path. Pushes to `main` always boot. Two traps the design avoids,
  so keep them avoided when editing: a workflow-level `paths-ignore` would leave the *required*
  "QEMU boot smoke" check never reporting, so docs PRs would hang pending — a job skipped by its
  `if:` reports success instead; and since a skipped required check is a pass, `qemu-smoke` boots
  whenever `boot-scope` did not *succeed*, so a broken classifier costs a boot rather than waving
  every PR through. Add a path to the skip list only if the kernel build provably never reads it,
  and add a self-test case with it
- **`miri` skips on docs-only PRs too**, on `boot-scope`'s answer and with the same `if:` as
  `qemu-smoke`, so it also runs whenever the classifier did not succeed. It is the slowest job
  (about 20 minutes against the boot's 10), and on a docs PR it was the only thing left running. A
  path on the skip list must therefore not be read by a host test of any crate on the `miri` job's
  `-p` list either; none is today
- `qemu-smoke` runs on the free `ubuntu-24.04-arm` runner and boots the kernel **four times**
  through the cargo runner (three until pre-Phase-7 chunk 6), each boot asserting exit 124, the
  timeout status a healthy run must produce:

  | Boot   | Command prefix                                         | Kernel                  | Timeout | Fed and typed | Checked as | Log               | Capture (checked)      |
  | ------ | ------------------------------------------------------ | ----------------------- | ------- | ------------- | ---------- | ----------------- | ---------------------- |
  | disk   | `MINIXRS_ROOT=disk`                                    | default                 | 180 s   | yes           | `gpu`      | `qemu-disk.log`   | `net-disk.pcap` (yes)  |
  | reboot | `MINIXRS_ROOT=disk MINIXRS_VBLK_IMAGE=target/disk.img` | default                 | 90 s    | no            | `reboot`   | `qemu-reboot.log` | `net-reboot.pcap` (no) |
  | ramfb  | `MINIXRS_FB=ramfb MINIXRS_ROOT=disk`                   | default                 | 180 s   | yes           | `ramfb`    | `qemu-ramfb.log`  | `net-ramfb.pcap` (yes) |
  | stubs  | `MINIXRS_ROOT=disk`                                    | `--features boot-stubs` | 90 s    | no            | `stubs`    | `qemu-stubs.log`  | `net-stubs.pcap` (no)  |

  **The third boot is the firmware-framebuffer machine's** (pre-Phase-7 chunk 9): `-device ramfb` in
  place of the virtio GPU, the same build and the same disk root as the first boot, fed, typed and
  screen-checked exactly as the first is. It is the only boot of slice 6.7's path — a framebuffer
  the firmware set a mode on, mapped into TTY as device memory — and of `vnet` over its mapped
  register page. Until that chunk the third boot was `ramdisk`, the image without its root partition
  with MFS falling back to the ramdisk, and a step after the log check compared the two backends'
  logs (`tools/diff-backends.sh`); both are gone, MFS no longer falls back, and nothing in CI boots
  a disk without a root (by hand it is `MINIXRS_ROOT=rootless`, and it mounts nothing). The first
  boot's files keep the name `disk`; the checker calls its kind `gpu`.

  The reboot attaches the image the disk boot just wrote, as-is, which is why the steps are in this
  order: the reboot-ordering rule, and the once-per-disk-boot rule beside it, are in
  [`build-and-boot.md`](./build-and-boot.md) under "THE REBOOT", with what each boot attaches. **The
  ramfb boot must not come between them**: it is a plain disk boot, so the runner rebuilds
  `target/disk.img` for it — which is also what gives it the *fresh* image its marker set requires
  (`persist gen=0`), not the one two boots have written to. (The ramdisk boot it replaced wrote
  `target/disk-rootless.img` and left the other image alone.) **The stubs boot is last, for two
  reasons**: it is a disk boot and rebuilds `target/disk.img`, which the reboot must find as the
  first disk boot left it; and its kernel is a second build of the kernel and of PM in the same
  target directory — made by `cargo kernel-aarch64 --features boot-stubs` on the line before its
  `timeout`, so the build is charged to no boot, where going back to the default build afterwards
  would be charged to whichever default boot came next. Why there is a stubs boot and what its
  marker pair proves are under [Markers](./testing-and-markers.md#markers) ("The stubs boot is
  checked against its own expected file"), the local command is "THE STUBS BOOT" in
  [`build-and-boot.md`](./build-and-boot.md), and what this short boot does **not** cover — with the
  hand-run full boot owed instead — is under
  [Prologue ordering](./servers-and-drivers.md#prologue-ordering). `tools/check-boot-log.sh
  <gpu|reboot|ramfb|stubs> <log>` then greps each log — the two full boots against the common marker
  files plus their machine's own pair, the reboot against its own pair only, the stubs boot against
  its own expected file and the common and the `gpu` forbidden files with its own — and all four are
  checked even if an earlier one fails, so one run shows the whole story. A third step checks the
  two full boots' network captures (the capture bullet below). All four logs are uploaded in the
  `qemu-boot-log` artifact, with the screen check's files and the four captures beside them (below).
  **Blocking** as of phase-5-prep chunk 7. The marker-file contract itself — which file a marker
  belongs in, what the scripts match, and why expectations must be first-occurrence-only — lives in
  [`testing-and-markers.md`](./testing-and-markers.md#markers)
- **The two full boots are fed their console input, on both consoles; the reboot and the stubs boot
  are not** (slices 6.5 and 6.6). Each full boot's stdin is `< <(FEED_CONSOLE_CEILING=280
  tools/feed-console.sh <its own log>)` — the form, the feeder, the second console's FIFO pair and
  the measurements behind them are under [Fed boots](./build-and-boot.md#fed-boots), and which
  marker lines depend on it under [Markers](./testing-and-markers.md#markers). The invocation did
  not change for the second console: the same script feeds `/dev/hvc0` through
  `target/hvc0.{in,out}` first and the serial console after. **Both full boots use the default FIFO
  pair, which is safe only because they run one after the other** — a job that ever ran two boots at
  once would have to give each its own `MINIXRS_HVC0`. Two more things are CI's own. The ceiling is
  **280 s** against the boot's 180 s timeout (1300 against 1200 until pre-Phase-7 chunk 6 — the
  timeout plus 100 both times), and the only thing it has to do is exceed that timeout: the build
  runs *inside* `timeout 180 cargo run`, so nothing is in front of the boot for the ceiling to allow
  for, and the feeder's clock starts with the boot's. The margin is so that the feeder never gives
  up on a boot that is still running; the cap is so that a boot that never parks a read does not
  leave a poller behind for long. Whoever changes a full boot's timeout changes its ceiling in the
  same edit. And the redirection reads and writes one log file on one command line, which
  `actionlint`'s shellcheck reports as an informational SC2094 — that is the design, not a finding.
  **On the runner it behaved as on the dev machine** (read 2026-12-20 from four merged runs of the
  boot as it was before chunk 6, [The runner, read](../plans/phase-6-virtio.md#the-runner-read)):
  its bash, QEMU 8.2.2 and firmware carry the bytes both ways over the `pipe` chardev's FIFOs, the
  feeder writes 22 to 31 s into a boot, and by the IPC counter the `hvc0` probe's read is parked
  when its first chunk arrives and the second comes seconds later — an inference; no line says it.
  Whether the *serial* probe's two chunks are two drains, a log cannot show. The feeder's lines all
  missing there with `cons.beside ok` present is the feeder path or the FIFOs, not a driver, until
  shown otherwise: the feeder's stderr says which stage it reached. The dumper's lines missing
  **alone** is the dumper's path, the next bullet's; which lines are whose is under
  [Markers](./testing-and-markers.md#markers)
- **Both full boots are typed at and screen-checked, by one script, and the check blocks** (slices
  6.7 and 6.8). It is steps inside `qemu-smoke`, not a job, so the gate count does not move. Before
  each full boot the boot step starts `MINIXRS_FBCHECK=target/release/minixrs-fbcheck
  tools/screendump.sh qemu-<boot>.log fb-<boot>.ppm > fb-<boot>.verdict 2>&1 &` in the background,
  runs the boot as before, and then settles the script with a small shell function, `finish_screen`:
  a script that has exited leaves its exit status in `fb-<boot>.rc`; **one still running when the
  boot's `timeout` has fired is killed and counted as failed** (`1` in the `.rc`, and a line saying
  so appended to the `.verdict`), because the script cannot see QEMU die and one that is still
  looking never saw a line it waits for or never got a scrolled dump to pass. Nothing fails there —
  all four boots still run. **Since slice 6.8 the script drives the boot as well as watching it**:
  it types the battery's keyboard probe over QMP, so it is the only source of the three keyboard
  lines the marker files require — and, since pre-Phase-7 chunk 6, of `minix.rs init: battery ok`,
  which needs the battery's last child to have read them — and a boot step that lost it would fail
  `check-boot-log.sh` as well as the screen check. **A pass in CI is two verdicts, and the check
  step asks for each by name.** After the four `check-boot-log.sh` calls, and whatever they said, it
  prints each `fb-<boot>.verdict` and fails, with an `::error::` naming `fb-<boot>.ppm` and
  `fb-<boot>.typed.ppm`, unless all three hold: the `.rc` is `0`; the verdict text matches `fbcheck:
  (ok|early) .* typed=yes` — the typed row was on the screen, exactly, which is the proof that TTY
  echoed it; and it matches `fbcheck: ok .* scrolled=yes` — a dump of a scrolled screen passed (the
  first cut of 6.7 took the first dump that passed, which in that slice's boot was an unscrolled
  one, and let a TTY whose scroll painted nothing through). The two greps are not the exit status
  said twice: they are what stops a script that one day exits 0 without having typed from passing,
  and each pattern starts at the verdict word because a `FAIL typed row not on screen` line holds
  the text `scrolled=yes` too. Since chunk 6 the typing comes at the end of the boot, with the
  screen long scrolled, so both verdicts normally arrive on one `ok … scrolled=yes typed=yes` line
  (locally; the runner is unread); the first pattern still accepts `early`, for a boot whose screen
  had not scrolled at the gate. **The reboot and the stubs boot are neither typed at nor
  screen-checked.** What the two verdicts prove, what the check forgives and how to read its verdict
  line are under [The screen check](./testing-and-markers.md#the-screen-check) and
  [The typed look](./testing-and-markers.md#the-typed-look)
- **The artifact carries the dumps.** `qemu-boot-log` uploads `fb-*.ppm`, `fb-*.verdict` and, since
  slice 6.9, the `net-*.pcap` captures — four since pre-Phase-7 chunk 6 — with the four logs, on
  every run (`if: always()`), pass or fail. The glob takes two pictures per full boot.
  `fb-<boot>.ppm` is the **last** dump its script took — the passing scrolled one on a pass, the
  last one looked at otherwise. `fb-<boot>.typed.ppm` is the script's copy of the typed look's dump
  (slice 6.8), kept because every later look overwrites the first file; it is the screen with the
  typed row on it, and on a `typed row not on screen` failure it is the evidence. Each `.verdict`
  holds the script's whole stderr: the typed look's line — normally the passing `ok … scrolled=yes
  typed=yes` itself — and, for a boot whose screen had not scrolled at the gate, an `early … (not
  scrolled yet)` line per change in the number of rows on the screen and the final `ok …
  scrolled=yes`; every failed look's reason; and the script's `PASS` line. `early` lines in a
  passing verdict are not a failure. `fb-*.rc` is the step's own bookkeeping and is not uploaded. A
  boot whose script never reached a dump (no gate line, no socket) has a `.verdict` and no `.ppm`;
  one that failed before or during the typing has no `.typed.ppm`
- **Every boot attaches a NIC and leaves a packet capture; the two full boots' captures are checked,
  and the check blocks** (slice 6.9). `tools/qemu-run.sh` attaches `virtio-net` on slirp with a
  `filter-dump` writing every frame to the file `MINIXRS_NETDUMP` names, and removes that file just
  before QEMU starts so a capture never holds two boots' frames. That removal is why **each boot
  names its own capture** in the boot step — `net-disk.pcap`, `net-reboot.pcap`, `net-ramfb.pcap`,
  `net-stubs.pcap`, relative to the job's directory beside the logs: with one shared name each boot
  would delete the one before it. A step of its own, **Check the network captures**, then runs
  `python3 -I tools/check-netdump.py` on `net-disk.pcap` and `net-ramfb.pcap`, checking both even if
  the first fails, and fails with an `::error::` naming the capture unless each prints `netdump: ok
  tx=1 rx=<n>`: the driver's boot frame, byte for byte, and slirp's ARP reply after it. A missing or
  unreadable capture is a `FAIL` (exit 1), not a skip. **The reboot's and the stubs boot's captures
  are uploaded but not checked**: nothing requires a boot cut short at 90 s to have run the driver.
  The step comes *after* the log check and carries `if: !cancelled() && steps.boot.outcome ==
  'success'`, so it runs whenever the boots did — a failed log check does not skip it, and its own
  failure does not skip the log check. **The two checked captures are of two transports** since
  pre-Phase-7 chunk 9 — `SYS_DEVIO` on the disk boot, the mapped register page on the ramfb boot —
  and the checker asks the same of both. Like the screen check it is steps inside `qemu-smoke`, not
  a job, so the gate count does not move. What the capture proves, beside the driver's own `tx ok`
  and `rx ok` lines, is in the spec of slice 6.9 (decision N9). **The QEMU install step asks for
  slirp by name**: `qemu-system-aarch64 -M none -netdev help | grep -qx user`, with an `::error::`
  naming the missing `user` netdev backend. slirp is a QEMU build option, and a QEMU without it
  would refuse the netdev only inside the boot's `timeout`, where it reads as an unexplained non-124
  exit. The `-M none` is not decoration: on QEMU 11.0.3 `-netdev help` alone exits 1 with "No
  machine specified" and prints no list, so the plain form fails on a QEMU that has slirp. **On the
  runner** (read 2026-12-20, [The runner, read](../plans/phase-6-virtio.md#the-runner-read)) the
  guard passes and `filter-dump` writes the same classic, link-type-1 capture as on macOS — but
  **the capture holds four frames there, not two**: Debian's edk2 brings IPv6 up on the card and
  sends an MLD report and a neighbour solicitation from its MAC, 3.8 to 5.4 s before the driver's
  ARP request. The checker passes over them: it counts boot frames and the replies addressed to the
  card. A check that counts every frame from the card's MAC would pass locally and fail on CI
- **`qemu-smoke` builds `tools/fbcheck` in a step of its own before the first boot** — the tool that
  checks each dump and, since slice 6.8, types at each full boot's keyboard — for `mkimage`'s reason
  below and one more: handed to the script through `MINIXRS_FBCHECK`, the pre-built binary means
  **no cargo runs beside a boot at all**. Left to build it itself the script would start a `cargo
  build` at the same moment as the boot's `cargo run`, the two would contend for `target/`'s lock,
  and whichever the boot lost would come out of its timeout
- **The screen check uses the default QMP socket, `target/qmp.sock`, for both boots** — safe for the
  reason the default FIFO pair is: the boots run one after the other. A job that ran two at once
  would give each its own `MINIXRS_QMP` as well as its own `MINIXRS_HVC0` (its own `MINIXRS_NETDUMP`
  every boot has already, run in sequence or not — the capture bullet below). Since slice 6.10 the
  screen is the `virtio-gpu-device`'s, not `ramfb`'s, and **the runner's QEMU 8.2.2 and
  `qemu-efi-aarch64` firmware leave the GPU alone as Homebrew's edk2 does** (no GOP, so Limine
  reports no framebuffer): every boot of four merged runs prints `[fb] gpu w=800 h=600`, and
  `screendump` over the unix QMP socket works there (read 2026-12-20,
  [The runner, read](../plans/phase-6-virtio.md#the-runner-read)). A firmware that **did** drive the
  GPU would hand Limine a framebuffer, the kernel would allocate no GPU surface, and `vgpu` would
  print the forbidden `no surface` — a loud failure, not a silent one. The install step asks for
  `virtio-gpu-device` by name, as it asks for slirp. The typing (slice 6.8) holds there too: all
  eight full boots read report `kbd ok n=14`, so a key every half second loses none on the runner —
  a lost key shows as a missing `kbd ok`, never as a `FAIL` line. The screen's mode is the kernel's
  constant since 6.10, so a different firmware default no longer moves the three geometry markers
  ([Markers](./testing-and-markers.md#markers)); `[fb] none` on both boots is the GPU not reaching
  the probe (the device, or the runner's QEMU), not the driver
- **The boots run in sequence in one job, not as a matrix.** A matrix would rename the required
  "QEMU boot smoke" check, which needs a branch-protection edit, and two QEMUs on one runner would
  starve each other. The price is the job's `timeout-minutes`, **60** since pre-Phase-7 chunk 6 (50
  before 6.3, 65 after it, 90 from 6.4): every boot burns its full timeout, so the boots cost 180 +
  90 + 180 + 90 s = 540 s = 9 minutes, where 6.4's three cost 1200 + 180 + 1200 s = 2580 s = 43
  minutes. By the rule that follows, 90 − 34 = 56 — the 45 minutes of build headroom the 65 had, the
  2 of rounding the 90 carried, and the 9 of boots — rounded up to 60 for the stubs boot's second
  build of the kernel and PM, which is made inside the boot step but outside any boot's `timeout`.
  Whoever changes any of the four timeouts changes `timeout-minutes` in the same edit, by the sum of
  the differences
- **`qemu-smoke` builds `tools/mkimage` in a step of its own before the first boot.** The runner
  builds the disk image through a nested `cargo run --release -p minixrs-mkimage`, which happens
  *inside* the boot's `timeout`; on a cold cache that compile would be charged to the first boot —
  seconds taken out of its timeout, and added to the wall-clock reading the budget is derived from
  (a skewed byte fraction, when that was the method). Pre-built, the nested cargo only runs it
- **`fbcheck`'s and the TTY renderer's host tests run in `coverage`**, like `mkimage`'s, since
  `coverage` runs every host test in the workspace. `minixrs-tty` was already on the advisory `miri`
  job's `-p` list, so the renderer's tests now run under Miri as well, although the library half is
  `#![forbid(unsafe_code)]` and gives Miri nothing new to find. **Six of the paint tests are
  `#[cfg_attr(miri, ignore = …)]`**: they draw whole 800×600 screens, and the `miri` run of `main`
  at `db91602` (the 6.7 merge) was cancelled at GitHub's six-hour limit inside them. The line was
  0.1 s of native time (2026-11-28, `--test-threads=1`, a loaded dev machine):
  `painting_by_diff_matches_painting_from_scratch_for_any_bytes` 31.6 s,
  `a_painted_grid_decodes_back_to_its_text` 11.2 s,
  `scrolling_text_repaints_exactly_the_cells_that_differ` 7.2 s,
  `scrolling_identical_rows_repaints_only_the_row_that_goes_blank` 0.50 s,
  `a_new_shadow_is_what_clear_leaves` 0.25 s and `scrolling_a_blank_screen_stores_nothing` 0.13 s
  are ignored; the next slowest, at 0.06 s and 0.05 s, still run. They are ignored rather than
  shrunk because their assertions are about the measured screen (its 37 rows, its 8-pixel margin,
  thousands of scrolls); `cargo test` and `coverage` run all of them. With that, `cargo miri test -p
  minixrs-tty` finishes: **library half 125 passed, 6 ignored; binary half 47 passed; 4630 s of wall
  clock** on that machine at a load average of 8 to 10 — against 2327 s for the same two halves with
  `--skip paint::`, so the 42 paint tests that still run cost about as much as everything else in
  the crate. The other seven packages then on the `-p` list took 1635 s there, which is where the
  job's `timeout-minutes: 120` comes from (6265 s is 104 minutes). **The runner's own time is far
  under that**: the `cargo miri test` step took 1389, 1128, 1044 and 789 s on four merged runs (read
  2026-12-20, [The runner, read](../plans/phase-6-virtio.md#the-runner-read)), 13 to 23 minutes. If
  the job is ever cancelled at the limit, find the test it stopped in before raising the number. Do
  not read Miri's `finished in` for any of this: its clock is virtual, and it reported 1271 s + 174
  s for the 4630. A new host test that takes more than about 0.1 s natively needs the same
  attribute, or a size that is smaller under `cfg!(miri)` the way the keymap's sweeps are.
  `minixrs-fbcheck` is not on the list: it has no `unsafe` either, and its tests open unix sockets
- **`mkimage`'s host tests run in `coverage`, and nowhere else.** There is no `cargo test` job:
  `coverage` runs `cargo llvm-cov --workspace --exclude minixrs-kernel`, which executes every host
  test in the workspace, the image writer's included. `minixrs-mkimage` is deliberately not in the
  `miri` list — it has no `unsafe` for Miri to check, and its tests build whole 38 MiB images.
  `minixrs-driver-rt` is in the advisory `miri` job's `-p` list, so the GPT *parser* is among what
  that job is configured to check. As of slice 6.4 that is a configuration and a local result, not a
  CI one: `cargo miri test -p minixrs-driver-rt` was run locally on the parser's commit and again on
  the slice's final tree (2026-11-22: 113 passed, 0 failed), and the branch had not run on CI
- **The runner is QEMU 8.2.2 and Debian's edk2 2024.02, not the dev machine's QEMU 11 and Homebrew's
  edk2 — and both things 6.4 left unvalidated hold there** (read 2026-12-20,
  [The runner, read](../plans/phase-6-virtio.md#the-runner-read)): Debian's `QEMU_EFI.fd` boots from
  a modern (version 2) virtio-mmio disk and reads the FAT32 and GPT `tools/mkimage` writes, and the
  1200 s / 180 s of that day cleared the runner's TCG with room (the budget bullet below, which also
  has what replaced them). Had the firmware failed, the disk boot's log would hold no kernel banner
  and the checker would report every marker missing. **The job no longer installs `ipxe-qemu`**
  (pre-Phase-7 chunk 5): since slice 6.9 no known reason remained for it. The workflow's comment
  first attributed its `efi-virtio.rom` to the virtio-blk-PCI ESP drive, which 6.4 removed; then —
  `info qtree` on a dev machine's QEMU 11.0.3 — to the `romfile` of `virtio-net-pci`, the default
  NIC `-M virt` added while the runner named no network. QEMU adds that NIC only when no network
  option is given (`info network`, same QEMU), and since 6.9 every boot gives one — the `-netdev
  user` behind its `virtio-net-device` — so the default NIC is gone too. The run made without it on
  purpose was chunk 5's own PR (run 50653810681): every boot and every check passed, so the package
  stays out. The record is 6.9's debt 6, in
  [`phase-6-virtio.md`](../plans/phase-6-virtio.md#slice-69-virtio-net-packet-io-only--milestone)
- **A slice can break the boot-timing budget, and "it passes locally" is not the check.** The budget
  was 45 s until slice 5.9, 120 s until 5.10a, and 240 s until 5.10b; **every raise has had the same
  cause and the same evidence**, and the number will move again. 5.9: `hello` stopped being a memcpy
  out of the boot archive and became ~200 KB read off the ramdisk through MFS and VFS, one
  `FS_MAX_IO` round at a time. 5.10a: init writes 32 KiB to `/etc/scratch` and reads every byte
  back, ~130 more device round trips plus the zone-allocation and inode write-back traffic under
  them. 5.10b: init's leak battery issues 256 doomed writes before one good one, each a grant plus a
  BDEV round trip. (The battery makes those writes since pre-Phase-7 chunk 6; "init" in this history
  is the program that held them then.) **The method, since chunk 6: wall-clock seconds from the
  start of `cargo run` to the last required marker, on the musl flavour — the one CI builds — with
  everything pre-built, compared with the same reading at the merge base; that chunk's paragraph
  below has the how and the why.** Until then the measurement was a marker's *position as a fraction
  of a fixed-timeout log* (`grep -abo` the marker, divide by `wc -c`), and every figure from here to
  that paragraph is one. 5.9 moved the last C marker from ~27% to ~71% of a 45 s run; 5.10a moved it
  from **27.98% to 56.20% of a 120 s run**, i.e. the boot roughly *doubled*, which cut the safety
  factor over local from 3.6x to 1.8x and is why the budget went to 240 s; 5.10b moved it again,
  **26.90% to 61.61% of a 240 s run**, a 2.29x jump leaving a 1.62x factor, and the budget went to
  600 s. 6.3 is the first measurement that did **not** raise it, and the first taken per backend: at
  a fixed 300 s the last required marker sits at **66.8%** of the disk boot's log and **48.1%** of
  the ramdisk boot's, against 48.1% and 55.7% for two boots of the merge base (the spread between
  two boots of one tree is that wide, so compare against both). The disk boot is the slower one
  because every block request is completed by a real interrupt instead of a memcpy; ~200 s local
  under a 600 s budget is a 3.0x factor, so the per-boot budget stayed and only `timeout-minutes`
  grew. Measure **both** full boots from now on and budget for the slower (the two were root
  backends then; since pre-Phase-7 chunk 9 they are the two machines). 6.4 raised it again, **600 →
  1200 s** for each full boot: the machine boots from one GPT disk, every write to it is followed by
  a flush (a second interrupt round trip), and the ramdisk boot is no longer device-free — it brings
  the rootless disk up and falls back. The measurement is two musl-flavour disk boots of the final
  code (2026-11-22, same dev machine, QEMU 11.0.3, `MINIXRS_SDK=/nonexistent` on the build and on
  the boot, `len=234280` in each log's `[ksys SYS_EXEC] … name=hello` line), compared in *seconds*
  because the logs differ in length — a fraction of a 450 s log is not comparable with a fraction of
  a 600 s one. The last required marker (`[diag vfs] pm-exit reset closed=1`) sits at 88.03% of a
  450 s log, **~396 s**, and at 65.57% of a 600 s log (byte 41 876 691 of 63 868 433), **~393 s**;
  the host's load average fell from 11.6 to 2.7 during the second boot and the two still agree
  within 3 s. The ramdisk boot was read once: 57.87% of a 450 s log, **~260 s**. Under 600 s that is
  1.5x for the disk boot, so the two full boots went to 1200 s — **3.03x** for the disk boot (1200 /
  ~396), the factor that let 6.3 keep its budget, and **4.6x** for the ramdisk boot. Each full boot
  burns its whole timeout, so the raise costs every booting CI run 20 minutes over 6.3; if the
  runner turns out faster than feared, the remedy is to lower the two numbers again. **The slice
  first set this budget from the wrong flavour**, by the trap the end of this bullet describes:
  every boot before its review round ran with the SDK installed and `MINIXRS_SDK` unset, so its
  `hello` was the SDK's 46 696 bytes (`len=46696`), not the 234 280-byte in-tree-musl one CI builds.
  Those SDK-flavour boots put the last required marker at 82.0–82.7% of a 300 s disk log across
  three boots of the final code (82.00%, 82.71%, 82.68%: ~246–248 s) and 59.3% of the ramdisk log
  (~178 s), with a spread across the slice's tasks of 68.4%–82.7% and 47.7%–59.3%; 900 s was chosen
  from them, read as 3.63x. Against the musl readings 900 s is 2.27x — under the ~2.5x at which
  every earlier slice raised — so it was corrected to 1200 s before the branch ever ran on CI. Up to
  `fs.leak` the two flavours' logs agree to within a few seconds; the whole difference is the C
  programs' phase, where `hello` and `fileio` are read through MFS and VFS a round at a time. The
  SDK figures remain true of an SDK-flavour boot and are fine for knowing how long an iteration boot
  takes; they are not a budget measurement. **Take the budget measurement in the musl flavour** —
  `MINIXRS_SDK=/nonexistent` on the build *and* on the timed boot — and confirm it from the log's
  `len=` before using the number. 6.3's 66.8% / 48.1% predate this discovery and their flavour could
  not be re-checked, so do not compare a new reading against them without re-taking the merge base.
  **The runner's own TCG factor was read on 2026-12-20, and the boot is not slower there.** Nothing
  of 6.4 had run on CI when 1200 s was chosen. There are **two readings, and they are not
  interchangeable**. By the prescribed byte fraction, on four merged runs the disk boot's last
  required marker sits at 23.85 to 24.44 % of its 1200 s log (286 to 293 s), the ramdisk boot's at
  14.5 % (174 s) and the reboot's `persist gen=1` at 12 % of 180 s (22 s) — figures of the boot as
  it was before pre-Phase-7 chunk 6, so only a fraction of a stubs-on full boot still compares with
  these (the method for a default boot is the wall-clock one, below). By the clock —
  `screendump.sh`'s wall time at `fs.hole ok`, carried forward by the IPC counter — the same markers
  are at about 300 s, about 184 s and (carrying a full boot's offset over to the reboot, which has
  no clock of its own) about 29 s; the factors are taken from these: **4.0x**, **6.5x** and about
  **6x**. The 6.10 branch read about 331 s and 258 s on the dev machine, so the boot reaches its
  markers *sooner* on the runner — though the runner's IPC counter runs slower, so it is not simply
  a faster host — and it is far steadier: 0.6 points across four runs, against ten between two local
  boots of one tree. No timeout moved. **A budget comparison can therefore be taken from two runs'
  `qemu-boot-log` artifacts**, which is a better instrument than two local boots; the local rules
  below still apply to a reading taken before the push
  ([The runner, read](../plans/phase-6-virtio.md#the-runner-read)). The reboot's 180 s came from a
  different number: it needed one line, `persist gen=1`, which landed about 34 s of local wall clock
  after `cargo run` started. CI's TCG was assumed slower than local when this was written and has
  since been read as no slower for this boot (above); still raise with real headroom rather than
  trimming to what passes here — think in the *factor* of the timeout over the reading, not in the
  reading's seconds alone, which are a property of the dev machine. **Pre-Phase-7 chunk 6 lowered
  all of it — 1200 → 180 s for each full boot, 180 → 90 s for the reboot, a fourth boot at 90 s —
  and changed the method.** The boot is a different boot: the demo stubs are off by default, so
  nothing spins beside the servers, and the battery's rotation ends after three rounds, after which
  the machine is at rest and prints nothing. Two things follow for anyone measuring. **A byte
  fraction is no longer a time**: the log stops growing when the boot rests, so the last required
  marker sits at 97–99 % of the log whatever the timeout was. Read **wall-clock seconds from the
  start of `cargo run`**, everything pre-built, by sampling the log's size a few times a second and
  noting when it first holds the marker. And **most of a full boot is the host's clock, not the
  guest's**: about 8 s of cargo, `mkimage`, QEMU's start, the firmware and Limine before the
  kernel's banner; then the feeder, which settles 3 s before its `/dev/hvc0` write and splits each
  of its two probes across a 3 s gap, and the 7 s it takes to type fourteen keys half a second
  apart. The guest's own work from the banner to `rotation ok` is about half a second. The readings
  (2026-12-20, dev machine, QEMU 11.0.3, musl flavour with `MINIXRS_SDK=/nonexistent`, load average
  1.3–2.6, each boot read twice): the full boots' last required marker, `minix.rs init: battery ok`,
  at **24.5 and 24.7 s** into the disk boot and **24.2 and 24.4 s** into the ramdisk boot, the
  screen check passed at its first look, 25 s in; the reboot's `minix.rs battery: persist gen=1` at
  **8.0 s**, twice; the stubs boot's last required line, stub D's `SYS_EXIT`, at **8.3 and 8.5 s**,
  a quarter of a second after the banner. The merge base, same machine, same hour, same way — one
  fed, typed disk boot at 600 s, stubs on as it then was — put its last required marker (`[diag vfs]
  pm-exit reset closed=1`) at 65.06 % of its log, **394 s**, which is the figure 6.4 measured, so
  the two are comparable: the disk boot is sixteen times shorter. 180 s is **7.3x** the full boots'
  24.7 s, deliberately above the 4.0x the runner was last read at, for 6.4's reason on the reboot —
  what is left of the boot is fixed cost and host-clock waiting, which do not scale the way guest
  work does — and 90 s is about **11x** the reboot's and the stubs boot's 8 s. **The first run on
  the runner** (PR #88) passed all four, its full boots at rest after 25 s by the dumper's clock, as
  locally; the two 90 s boots print no clock. What was known of the runner before was thin: its
  reboot's `persist gen=1` sat at 12 % of a 180 s log, 22 s by the byte fraction, and the 29 s above
  is that fraction plus an offset carried over from another boot — an inference, not a time the
  runner printed — taken while that boot still had the stubs spinning. Neither figure times this
  boot; the timeouts stand on the local readings alone. The runner's reading is owed after the
  branch's first runs, and it is taken from the artifact's logs together with the feeder's and the
  dumper's own `after <n>s` lines in the step's output and in `fb-*.verdict`, since the byte
  fraction no longer tells the time. **Pre-Phase-7 chunk 7 did not move it** (2026-12-22, the same
  machine and method; the load average was 1.0–2.7 over the merge-base boots and was not noted for
  the branch's): the root image doubled to 2 MiB, the leak probe went from 256 failing writes to
  512, and the rotation gained a fifth program, and `minix.rs init: battery ok` came at **24.9,
  25.0, 25.4 and 24.6 s** into four disk boots of the branch and **24.7 s** into one ramdisk boot,
  against **24.6 s**, three times, at the merge base. The `fs.leak` phase roughly doubled, from
  about 0.05 s to about 0.11 s by the host's arrival times, which is lost in a boot that is mostly
  the host's clock. No timeout moved. **Pre-Phase-7 chunk 9 did not move it either** (2026-12-25,
  the same machine, the step's four boots run locally in its order): the third boot became the
  `MINIXRS_FB=ramfb` machine's, and by the dumper's own clock the battery's `kbd ok` and the passing
  look came **25 s** after the script started on the ramfb boot and **25 s** on the disk boot before
  it — the same boot on another screen. The runner has not run a ramfb boot since slice 6.10 and has
  never run this one; its reading is owed after the branch's first runs. **Slice 7.1 did not move
  it** (2026-12-27, the same machine, the step's four boots run locally, each once, the load average
  1.5–2.4 for them and 5.1 for a second default boot): `minix.rs init: battery ok` came **25.2 and
  25.3 s** into two default boots and **25.0 s** into the ramfb boot, the screen check passing at
  its first look 25–26 s in; the reboot's `persist gen=1` at **8.6 s** and the stubs boot's last
  required line at **9.0 s**. The battery's six descriptor probes and `/bin/fds` — three more forks
  and two more execs, after the rotation — are lost in a boot that is mostly the host's clock. The
  merge base was not re-read that day; the comparison is with the 24.6–25.4 s of chunks 7 and 9. No
  timeout moved. **Slice 7.2 did not move it** (the same day, machine and way, the load average 2.0
  to 4.1): `minix.rs init: battery ok` came **24.8 and 25.0 s** into two default boots and **24.9
  s** into the ramfb boot, the screen check passing at its first look 25 s in; the reboot's `persist
  gen=1` at **8.4 s** and the stubs boot's last required line at **8.8 s**. The battery's five
  identity probes — forty-seven more forks, forty-one of them one chain — take 0.04 s. No timeout
  moved. Nor did the trail fix round of 2026-12-28, which made the battery wait for the orphan
  probe's grandchild (load average 1.8 to 5.7): **26.3 and 24.7 s** into two default boots and
  **25.1 s** into the ramfb boot, the reboot's line at **8.3 s**, the stubs boot's last at **8.8
  s**, the five probes 0.05 s. **The signature of a timeout that is too tight**: a full boot whose
  markers are missing from some point to the end, with `minix.rs battery: kbd wait` present,
  `minix.rs init: battery ok` missing, and the dumper "still running when the boot ended" — a boot
  stopped in the middle of its typing. Suspect the budget before a regression, and raise the boot's
  timeout, its `FEED_CONSOLE_CEILING` (the timeout plus 100) and `timeout-minutes` together. A
  stubs-on *full* boot is no CI boot and keeps the old shape: it is the slow one, and the figures
  before this paragraph are still what to compare it with. Two mechanical notes: `git stash` does
  **not** give you the "before" once the slice is committed on a branch — detach to the merge base,
  and stash only the doc edits so `target/` and `target/musl-sysroot` survive and the two boots
  differ in nothing but the code. And build (`cargo build`) before the timed `cargo run`, or the
  rebuild lands inside the timeout and is counted in the seconds read. A third, which has already
  cost one silently-wrong measurement: **`$MINIXRS_SDK` does not persist across separate shell
  invocations**, so setting it in one command and booting in another measures the **SDK** flavour,
  not the musl one the number is defined against. Confirm the flavour from the installed `hello`'s
  size, the `len=` on the log's `name=hello` line — 128,536 musl and 34,048 SDK as read on
  2026-12-22, and in the fallback whatever `len=` the same log's `name=worker` line carries (14,904
  that day, 14,992 on 2026-12-27); the installed file is the stripped one since pre-Phase-7 chunk 7,
  and the numbers move with the toolchain — rather than trusting the build warning. A boot-time
  selftest that reads a **configuration-dependent** file is the usual culprit: prefer `/etc/pattern`
  (40 KiB in every config, so its count is assertable too) over `/bin/hello`, whose size is a
  property of the flavour
- **Check the host before believing a budget reading.** A wall-clock reading moves with the host's
  load directly, so note the load average beside it and read each boot twice. A byte fraction — the
  method until pre-Phase-7 chunk 6, and still the one for a stubs-on full boot — is a position in a
  log whose length follows host speed: compare the run's final `[ipc N]` with an earlier run of the
  same length. 6.7's second recorded run ended at 6.6 M against 54 M and read 74% where a quiet host
  read 65%.
- Before pushing, the blocking gates must be green: `cargo fmt --all --check`, `cargo clippy
  --workspace --all-targets -- -D warnings` (locally this lints the kernel too), `cargo clippy -p
  minixrs-mfs --features server --all-targets -- -D warnings` (nothing else lints MFS's `[[bin]]`,
  whose `required-features = ["server"]` hides it from every other job), `cargo clippy -p
  minixrs-kernel --target aarch64-unknown-none -- -D warnings` plus the same with `--features
  boot-stubs`, and — after a change to any of the five published crates — the `clippy` job's rustdoc
  step above. Run `cargo fmt --all` to fix formatting
- CI's `clippy` and `coverage` still pass `--exclude minixrs-kernel`, but for **runner cost, not
  correctness**: `forced-target` means they *could* build the kernel, at the price of clang
  cross-assembling the `.S` files plus one nested build per entry of `kernel/build.rs`'s `servers`
  array on an x86 blocking gate. So a local `cargo clippy --workspace --all-targets` does lint
  kernel code, while CI delegates that to the **blocking** `clippy-kernel` job (`ubuntu-24.04-arm`),
  which runs twice — default features, which since pre-Phase-7 chunk 6 is the stub-free config, and
  `--features boot-stubs`, which is the only thing that lints the stub installer and the `#[allow]`s
  inside `cfg(feature = "boot-stubs")` code (until that chunk the second run was
  `--no-default-features`, for the config that was then the unusual one). No `--all-targets` there:
  the kernel is `no_std`/`no_main`, so there is no test harness to build. It is **clean as of the
  chunk-5 bump** (former lints fixed or carrying a per-item `#[allow(clippy::…)]` + rationale: the
  `nomem`-asm pointer in `sched::set_tpidr_to` is a value-not-deref false positive, `Proc::EMPTY`
  must stay `const` for its array-repeat init, the two `mem::forget(aspace)` are defensively
  future-`Drop`-safe, and the many-arg boot helpers mirror the `elf.rs` precedent). Keep it clean
  when touching kernel code — it now blocks
- `cargo fmt --all` still covers the kernel: cargo-fmt enumerates all workspace *members* (not just
  default ones), and rustfmt follows `mod` declarations without evaluating `cfg`. Likewise
  `audit`/`deny` still see the kernel's deps, because it remains a member sharing one `Cargo.lock`
- The toolchain is **pinned to a dated nightly** in `rust-toolchain.toml` (bare `nightly` let new
  lints/fmt rules break CI with no code change); bump it deliberately, not incidentally
- `Cargo.lock` **is committed** (so audit/deny are reproducible) — do not re-add it to `.gitignore`
- Third-party actions are pinned to full commit SHAs, each with a comment naming the **exact**
  release the SHA is (`# v7.0.1`, not `# v7`) — the form Dependabot rewrites in place; keep that
  when editing. The four tools `taiki-e/install-action` fetches (`cargo-audit`, `cargo-deny`,
  `cargo-geiger`, `cargo-llvm-cov`) are pinned too, as `tool: name@version`: a tool that floats is a
  gate that can change with no commit
- **Dependabot opens one grouped PR a month for `cargo` and one for `github-actions`**
  (`.github/dependabot.yml`, phase-7-prep chunk 2). Each is a full CI run. Two gates treat it
  specially: `dco` passes its commits on the one exception `tools/check-dco.sh` makes (the bot
  authors as its noreply address and signs off as `support@github.com`, so the author-email rule can
  never match it; exactly that pair is accepted and nothing wider), and `sonar` is not skipped for
  it: branch protection requires the `SonarCloud Code Analysis` check that only a scan posts, so a
  skipped scan leaves the PR waiting for ever. Its runs read the Dependabot secret store and not the
  Actions one, which is one reason the scan holds no secret at all (next rule). What it does **not**
  move is listed at the top of its config: the nightly, the `tool:` versions above, dprint and its
  plugin, mdBook, Limine and the musl fork are still bumped by hand
- **SonarCloud is secretless — there is no `SONAR_TOKEN` secret, and none should be added.** The
  `sonar` job has `id-token: write`, and `SonarSource/sonarqube-auth-action` exchanges the job's
  GitHub OIDC identity for a 30-minute token immediately before the scan. That depends on two
  settings outside this tree: "Enable secretless analysis for GitHub Actions" on in the SonarQube
  Cloud organisation (off → the auth step fails with "Access denied"), and Automatic Analysis
  disabled (CI-based instead). Fork PRs get no `id-token: write` from GitHub, so the job skips them.
  Any workflow on any branch of this repository can mint a token for the project; SonarQube Cloud
  offers no narrower trust
- Add every new `userland/**/src/main.rs` to `sonar.coverage.exclusions` — they are freestanding
  entry points with no host-testable logic (slice 4.7)
- **Publishing:** see `RELEASING.md` — `release.yml` publishes the five library crates to crates.io
  on a `v*` tag push, bottom-up dependency order mandatory; verify locally with the five-crate
  `cargo package -p …` command documented there

## The SDK flavor has zero CI coverage

No CI job installs the minix.rs SDK (an LLVM build is hours), so `$MINIXRS_SDK` is never set on a
runner and the SDK `hello` flavor is never exercised — a regression in the patched clang driver
ships green.

**This is a deliberate, tracked decision, not an oversight.** Pre-Phase-6 chunk 6 kept the gap and
deferred an SDK CI job until tooling builds the SDK on a Linux host; the reasons, the job's sketched
shape and the revisit trigger are in
[`phase-6-prep.md`](../plans/phase-6-prep.md#chunk-6-sdk-flavor-ci-coverage). Until then the matrix
below is the only thing that exercises the SDK flavour, so skipping it is shipping untested.

The mitigation is local. Run the **three-boot matrix** when touching `build_c_*`:

| Row | How to force it                                                      | Flavour reached       |
| --- | -------------------------------------------------------------------- | --------------------- |
| 1   | `$MINIXRS_SDK` pointing at a real SDK prefix                         | `HelloFlavor::Sdk`    |
| 2   | `MINIXRS_SDK=/nonexistent`, `target/musl-sysroot` present            | `HelloFlavor::Musl`   |
| 3   | `MINIXRS_SDK=/nonexistent` **and** `target/musl-sysroot` moved aside | `HelloFlavor::Worker` |

- Run at least one `clippy-kernel` invocation with `MINIXRS_SDK=/nonexistent`, so the path CI
  compiles is the one you linted.
- **Row 3's sysroot is `target/musl-sysroot`, inside the repo** — not `~/toolchains/minixrs/sysroot`
  or anything else under `$MINIXRS_SDK`. `kernel/build.rs`'s `build_c_musl` looks there and nowhere
  else. This file used to say only "moved-aside sysroot", which reads as the SDK's, and sent the
  user-VA-map slice's dispatcher to the wrong directory — with `MINIXRS_SDK=/nonexistent` the
  selector never consults the SDK prefix at all, so moving *that* aside silently re-runs the musl
  row and tests nothing. Name the path when you record the row.
- **Row 3 needs `MINIXRS_SDK=/nonexistent` too.** On a machine that has a usable SDK the flavor
  selector never reaches the sysroot, so moving it aside alone re-runs the SDK row — 5.10a nearly
  recorded that as a passing fourth row.
- **A correct row 3 FAILS `check-boot-log.sh`, by design.** The fallback packs `worker` under the
  name of every C program (`hello`, `fileio`, `args`, `spawn` and, since slice 7.1, `fds`), so the C
  programs' own markers cannot appear. Exactly **thirty-two** expected markers go missing and
  nothing else (observed with slice 7.1 complete, 2026-12-27; the next bullet has the run) — the
  twenty-five of the run before `fds` existed, which this sentence goes on to list, less one, plus
  `fds`'s eight — on a [fed](./build-and-boot.md#fed-boots), typed boot; one that lacks its feeder
  or its dumper loses the host-helped lines of [Markers](./testing-and-markers.md#markers) on top —
  `hello`'s five (`hello: Hello from C!`, `hello: stderr works`, `hello: errno ok`, `iov-end`,
  `hello: iov ok match=1`), `fileio`'s ten (`fileio: read ok`, `lseek ok`, `lseek deny ok`, `readv
  ok`, `fresh-buf ok`, `seek-hole ok`, `brk ok`, `stdio ok`, `mmap ok`, `malloc ok`), `args`'s two
  (`args: argc=1 argv[0]=args`, `args: two-file ok sum=350`), VFS's `[diag vfs] pm-exit freed=1`
  (`pm-exit reset closed=1` until slice 7.1 renamed it), since `worker` exits with no file of its
  own left open (true of that run; since slice 7.1 one `worker` does exit holding a file, and the
  line is back — the next bullet), and the seven pre-Phase-7 chunk 8 added: `spawn`'s five lines
  (`ppid ok`, `exited status=4`, `wnohang ok`, `killed sig=15`, `denials ok n=5`), `args`'s
  four-argument line and the kernel's `[exec] argc=4 envc=1`. `battery: spawn ok` still prints,
  because the battery accepts the stand-in's exit code there as the rotation does. The five
  exec-trace markers that name the C programs still match — `name=hello src=grant entry=`,
  `name=fileio src=grant entry=`, `name=args src=grant entry=`, `[ksys SYS_EXEC] target=26
  name=fileio` and `[ksys SYS_EXEC] target=27 name=args` — because `worker` is exec'd under those
  names, off the root filesystem. So does everything the battery says about its rotation and its
  end: `rotation ok rounds=3 n=15` (the rotation accepts `worker`'s exit code from the three
  stand-ins, for exactly this build), the two slot lines `child_nr=24` and `child_nr=25`, `exec
  stack ok`, `kbd wait` and `init: battery ok`; no forbidden line fires, and the screen check still
  gives both verdicts, the shorter console scrolling all the same. (Last observed in pre-Phase-7
  chunk 8's verification, 2026-12-23, fed and typed on a disk boot: 271 of 296, these twenty-five
  `MISSING` and no others, no `FORBIDDEN` line, `len=14952` on all three `src=grant` lines,
  `rotation ok rounds=3 n=15`, `battery: spawn ok`, `fs.leak ok n=512` — the built image's free
  zones were not recounted — and the dumper's exit 0 with both verdicts at look 1. Chunk 7's review
  round saw the same shape on 2026-12-22, before `spawn` existed: 258 of 276, the eighteen of then,
  `len=14904`, 472 free zones in the built image. Chunk 6 saw it on 2026-12-20 with two C programs:
  256 of 272, the sixteen of then, `len=14856`.) Any *other* missing marker is a real regression —
  and a **full `PASS` on row 3 (every check of the common and machine sets, none missing) means the
  fallback did not engage**, so what you measured was the musl row again. Rows 1 and 2 must be fully
  clean — **with one standing exception for row 1 after an ABI change the C library has to follow**:
  the SDK's sysroot is built by the tooling repo, so until that repo's hand-off rebuilds it, an
  SDK-built program calls a libc that predates the change. After pre-Phase-7 chunk 8 that means
  `spawn` built with the SDK fails at its first `fork()` (`spawn: fork FAIL child=a errno=38`,
  `battery: spawn FAIL status=0xa00`) until
  [the tooling hand-off](../superpowers/plans/2026-12-23-processes-from-c-tooling.md) is executed.
  Run the row and record its result as it is. (Observed 2026-12-23, fed and typed on a disk boot
  against the SDK whose build warning names `musl=ff8769aa…`, the libc before chunk 8: 286 of 296 —
  exactly eight `MISSING`, which are `[exec] argc=4 envc=1`, `args`'s four-argument line, `spawn`'s
  five and `battery: spawn ok`, and those two `FORBIDDEN` lines; every other marker there, and the
  screen check passed. Row 2 on the same day, with the bumped in-tree musl: 296 of 296.)
- **Slice 7.1 moved all three rows; all three were run with it complete on 2026-12-27**, each a fed
  and typed default-machine boot on the dev machine, `external/musl` at the fork's
  `dup`/`dup3`/`fcntl` commit (`2fb2a93a`).
  - *Row 2*, the musl flavour: **325 of 325**, the screen check `typed=yes scrolled=yes` at look 1,
    `len=128536` on `hello`'s line. (Before the bump the same boot failed exactly ten checks — eight
    `MISSING`, `fds`'s seven lines after `inherit ok off=5` and `battery: fds ok`, and two
    `FORBIDDEN`, `minix.rs fds: dup FAIL dup rc=-1 errno=38` and `minix.rs battery: fds FAIL exit
    status=0x200` — observed 2026-12-26.)
  - *Row 3*, the fallback: **293 of 325 — thirty-two `MISSING` and no `FORBIDDEN` line**, the screen
    check passing with both verdicts at look 1, `len=14992` on all four `src=grant` lines (`hello`,
    `fileio`, `args`, `fds`). The thirty-two are the twenty-five above less `[diag vfs] pm-exit
    freed=1`, plus `fds`'s eight step lines (`minix.rs fds: inherit ok off=5` … `cloexec ok`), which
    only the real program prints: **25 − 1 + 8 = 32**, as the code had it. `battery: fd.cloexec ok`
    and `battery: fds ok` both print — `worker` is the one stand-in that accepts an argument block,
    under the name `fds`, and the battery accepts its exit code — so there they prove only the exec
    and the wait; the other five descriptor lines (`fd.inherit`, `fd.dup`, `fd.mode`, `fd.deny ok
    n=20`, `vfs.pm`) are raw IPC and print as on any flavour. **`[diag vfs] pm-exit freed=1` is
    printed, once**: `fd.cloexec`'s child execs `/bin/fds`, which here is `worker`; the exec's sweep
    closes the two marked descriptors, and the stand-in — which closes nothing — exits still holding
    the third, on an open file no other process references, so VFS prints the line for that exit.
    (The real judge closes the survivor before it exits, which is why the musl row gets the line
    from `fileio` alone, three times.) The one `[exec] argc=` line with a block is that probe's too,
    `[exec] argc=5 envc=0`, where the other rows have `spawn`'s `argc=4 envc=1`.
  - *Row 1*, the SDK flavour, is **red, and one step redder than this file predicted**: 304 of 325,
    seventeen `MISSING` and four `FORBIDDEN`, against the SDK at `~/toolchains/minixrs` whose build
    warning names `musl=ff8769aa…` — the libc before pre-Phase-7 chunk 8, since neither tooling
    hand-off has been executed. Chunk 8's ten are unchanged (`[exec] argc=4 envc=1`, `args`'s
    four-argument line, `spawn`'s five and `battery: spawn ok` missing; `minix.rs spawn: fork FAIL
    child=a errno=38` and `minix.rs battery: spawn FAIL status=0xa00`). Slice 7.1 adds eleven: all
    **eight** of `fds`'s step lines and `battery: fds ok` missing, and `minix.rs fds: inherit FAIL
    fork rc=-1 errno=38` with `minix.rs battery: fds FAIL exit status=0x100` — `fds` stops at its
    *first* step there, at `fork()`, not at its second, because that library has no `fork` either.
    The battery's six raw-IPC lines print, `fd.cloexec ok` included (its judge, built with the SDK,
    needs only `write` and `close`), `[diag vfs] pm-exit freed=1` prints, the screen check passes
    (`wraps=4`), and `len=34048` is on `hello`'s line. The row stays red until
    [the tooling hand-off](../superpowers/plans/2026-12-26-descriptor-model-tooling.md) rebuilds the
    SDK's sysroot against the new fork commit, whatever `external/musl` pins; a sysroot rebuilt only
    as far as chunk 8's commit would show the ten-check `dup FAIL` shape of row 2 before the bump.
- **Slice 7.2 changed no row's shape, and all three were run with it complete on 2026-12-27**, each
  a fed and typed default-machine boot on the dev machine, `external/musl` at `1d83e6ab`. The slice
  added twelve checks — six expected lines, six forbidden — and no C, so each row is 7.1's with
  twelve more passes: the six new lines (`orphan ok ppid=1`, `init: reaped status=0xa500`,
  `orphan.zombie ok`, `pid.fresh ok`, `vm.brk ok`, `proc.cap ok slots=44`) are raw IPC from Rust and
  print on every flavour.
  - *Row 2*, the musl flavour: **337 of 337**, `typed=yes scrolled=yes` at look 1, `len=128536` on
    `hello`'s line.
  - *Row 3*, the fallback: **305 of 337 — the same thirty-two `MISSING` and no `FORBIDDEN` line**,
    both screen verdicts at look 1, `len=14992` on `hello`'s `src=grant` line.
  - *Row 1*, the SDK flavour (`musl=ff8769aa…`, neither tooling hand-off executed): **316 of 337 —
    the same seventeen `MISSING` and four `FORBIDDEN`**, both screen verdicts at look 1, `len=34048`
    on `hello`'s line.

Identify the flavour from the **build-script warnings**, never from the boot log: the C markers are
byte-identical across the SDK and musl flavours, so the log physically cannot tell them apart.

| Flavour               | Warning on the build                                                                                                                     |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `HelloFlavor::Sdk`    | `hello, fileio, args, spawn, fds: built with the minix.rs SDK at <prefix> (<stamp>)`                                                     |
| `HelloFlavor::Musl`   | **none** — silent by design                                                                                                              |
| `HelloFlavor::Worker` | ``no C toolchain for the C programs (hello, fileio, args, spawn, fds); packing `worker` under each name. …`` (grep for `no C toolchain`) |

`Musl` is silent on purpose (the comment over the flavour `match` at the end of `kernel/build.rs`'s
`build_boot_image`): it is what every CI job builds, and warning on the norm is how people learn to
ignore build-script warnings, which would cost us the two that mean something. **An empty flavour
line is the musl result, not a failed grep** — do not go hunting for a warning that was never meant
to exist. One warning is **not** a flavour line and appears on rows 2 and 3 alike, because both
force the selector with a prefix that does not exist: `MINIXRS_SDK is set to /nonexistent but
/nonexistent/bin/clang is missing; falling back to the in-tree musl sysroot`. It says the SDK was
passed over, not what was built; on row 3 the fallback warning follows it.

Treat an image-base or stack move as a **mandatory** matrix run. `$MINIXRS_SDK` does not persist
across separate shell invocations, which is how a matrix row silently measures the wrong flavour;
the table above is how you confirm the flavour you actually built, and the boot-timing bullet above
states the same trap for timing runs — which slice 6.4 then fell into for every budget reading it
took: an installed SDK is found without `MINIXRS_SDK` being set at all, so "I did not set it" is not
"musl". Read `len=` off the log's `[ksys SYS_EXEC] … name=hello` line.
