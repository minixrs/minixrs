# Releasing

minix.rs publishes its reusable libraries to crates.io under the `minixrs` umbrella crate. The OS
binaries (kernel, servers, drivers, userland) carry `publish = false` and are never released to the
registry.

## Published crates (publish order)

crates.io rejects `path`-only dependencies, so each crate must be on the registry before anything
that depends on it. The release workflow publishes them bottom-up:

1. `minixrs-kernel-shared`
2. `minixrs-ipc`
3. `minixrs-server-rt`
4. `minixrs-driver-rt`
5. `minixrs` (facade — re-exports the four above)

All five share a single version via `[workspace.package]` in the root `Cargo.toml`.

## When

**At each phase close**, cut by that phase's close-out prep — a chunk of its own, after the prep's
dependency refresh so the release is built by the pins the next phase will use. A release between
phases is for a fix a registry user needs and nothing else.

## What a version means

`minixrs-kernel-shared` is the system's ABI, so the shared version is the ABI's too.
[`docs/conventions/abi.md`](docs/conventions/abi.md#crate-versions-and-the-abi) has the rule; in
short, a deliberate ABI change is at least a minor version.

## One-time setup: Trusted Publishing

The release workflow holds **no stored token**. It authenticates by
[crates.io Trusted Publishing](https://crates.io/docs/trusted-publishing): GitHub issues the run an
OIDC token, crates.io exchanges it for a short-lived publish token, and the workflow revokes that
when the job ends. There is nothing to expire and nothing to rotate.

Each of the five crates carries the trust in its own settings on crates.io, so the setup is done
five times, by a crate owner — **confirm all five before pushing a tag**. A crate without the
setting is where the run stops, and the crates ahead of it in the order are by then published. The
crates.io page linked above is the authority for the form; what it asks for, per
[RFC 3691](https://rust-lang.github.io/rfcs/3691-trusted-publishing-cratesio.html):

| Field             | Value         |
| ----------------- | ------------- |
| Repository owner  | `minixrs`     |
| Repository name   | `minixrs`     |
| Workflow filename | `release.yml` |
| Environment       | *(empty)*     |

crates.io matches the workflow by **filename**: renaming `release.yml` breaks the publish until the
five settings follow. A sixth published crate needs a setting of its own; as RFC 3691 designed it,
one can be added only to a crate that already exists, so its first version would be published by
hand with a token — read the live page before assuming either way.

## Cutting a release

1. On a branch: bump `version` in `[workspace.package]` (root `Cargo.toml`) **and** the `version =`
   of every intra-workspace dependency in the five manifests — cargo does not inherit those. Check
   each crate's `description` and `README.md` against what the crate now is, add the release's entry
   to [`CHANGELOG.md`](CHANGELOG.md), and run the dry run below. Merge via PR as usual.
2. If the minimum Rust version may have moved, re-read it: build and test the five crates outside
   this workspace with the stable toolchain `rust-version` names, for the host and for
   `aarch64-unknown-none`. Nothing in CI checks `rust-version`; this step is the only proof of it.
   (`0.2.0`'s 1.88 was read this way: 1.87 fails on a let-chain in `minixrs-driver-rt`.)
3. From `main`, tag and push. **This is the step that cannot be undone** — a published version can
   be yanked, never replaced or deleted:
   ```sh
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```
4. The tag triggers `.github/workflows/release.yml`, which runs `cargo publish --locked` for each
   crate in the order above. Modern cargo blocks until each new version is visible in the index, so
   dependents resolve cleanly.
5. Verify: `cargo search minixrs` shows the new version for all five, the docs.rs page of each
   builds, and a scratch crate outside the workspace that depends on `minixrs = "X.Y"` builds for
   `aarch64-unknown-none`.

**If the run fails part-way**, the crates before the failure are published and stay published. The
workflow is written for that: it skips any crate whose version is already on the registry, so once
the cause is fixed on crates.io's side — a missing trusted publisher is the likely one — **re-run
the failed run** from the Actions tab. A re-run uses the workflow and the sources of the tagged
commit, so a cause that needs a commit cannot be fixed this way: publish the remaining crates by
hand with a short-lived token, or abandon the version and release the next patch. Never move or
re-push a version's tag.

The workflow also refuses a tag that does not name the manifests' version — cargo publishes what the
manifest says, whatever the tag is called.

## Dry run (local)

`cargo publish --dry-run` resolves dependencies against the **registry**, so only the bottom crate
(`minixrs-kernel-shared`) can be dry-run in isolation — the dependents fail until their deps are
actually on crates.io. To verify the whole chain offline, package the five crates together: cargo
unpacks each just-packaged sibling into a temporary registry and verify-builds the dependents
against it, in order — exactly what the live publish does:

```sh
cargo package -p minixrs-kernel-shared -p minixrs-ipc \
              -p minixrs-server-rt -p minixrs-driver-rt -p minixrs
```

(Use `--allow-dirty` if you have uncommitted changes. Avoid `cargo package --workspace` — it also
tries to package the `publish = false` binary crates, whose intra-workspace deps deliberately omit
versions, and aborts.)
