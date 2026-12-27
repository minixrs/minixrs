// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
// Assembles the per-arch entry path and exception vectors into the kernel.
//
// .S files go through clang (cross-targeted at the kernel triple) and the
// resulting .o files are passed straight to the linker via cargo:rustc-link-arg.
// We deliberately *avoid* the cc crate's static-library packaging because the
// linker's archive member resolution wouldn't pull in `_start` (it's only
// referenced via the linker-script `ENTRY` directive, not from any Rust
// symbol). Direct .o linkage sidesteps that, and it also dodges the
// macOS-ar/ELF-object mismatch entirely.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use minixrs_kernel_shared::callnr::VFS_EXEC_MAX;

fn main() {
    // The kernel is bare-metal only. It used to collapse to a no-op `main` on
    // host targets so `cargo check --workspace` stayed green, at the cost of
    // hiding every module behind `#[cfg(target_os = "none")]` — and therefore
    // from every lint gate.
    //
    // `forced-target` in Cargo.toml now pins this package to
    // aarch64-unknown-none for *every* cargo invocation, so in practice this
    // arm is unreachable. It stays as defense-in-depth: if that unstable
    // feature is ever dropped, this turns a cascade of `no_main` /
    // unset-`BOOT_IMAGE_PATH` errors into one actionable message, and it fires
    // before rustc runs.
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "none" {
        println!(
            "cargo::error=minixrs-kernel is a bare-metal crate (target_os = \"none\"); it \
             cannot be built for the host (got target_os = \"{target_os}\"). Build it with \
             `cargo kernel-aarch64`. If you are seeing this at all, the `forced-target` key \
             in kernel/Cargo.toml is not taking effect — check that cargo still supports the \
             unstable `per-package-target` feature."
        );
        return;
    }

    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").expect("CARGO_CFG_TARGET_ARCH unset");
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR unset"));

    // The `boot-stubs` feature (opt-in, off by default) gates the demo stubs
    // A–D. Build scripts can't see `#[cfg(feature = ...)]`, so read the env var
    // cargo sets for enabled features. On ⇒ assemble `user_stub.S` and build PM
    // with its own `boot-stubs`, so PM seeds the slots this kernel fills; off ⇒
    // neither, and PM's default build leaves the slots empty.
    let stubs = std::env::var_os("CARGO_FEATURE_BOOT_STUBS").is_some();

    match arch.as_str() {
        "aarch64" => {
            let mut sources = vec![
                "src/arch/aarch64/entry.S",
                "src/arch/aarch64/vectors.S",
                "src/arch/aarch64/trap.S",
                "src/arch/aarch64/interrupt.S",
            ];
            if stubs {
                sources.push("src/arch/aarch64/user_stub.S");
            }
            for src in &sources {
                println!("cargo:rerun-if-changed={src}");
                let stem = std::path::Path::new(src)
                    .file_stem()
                    .unwrap()
                    .to_string_lossy();
                let obj = out_dir.join(format!("{stem}.o"));
                let mut clang = clang_command("clang");
                clang.args(["--target=aarch64-unknown-none", "-ffreestanding"]);
                if stem == "user_stub" {
                    clang.args(stub_endpoint_defines());
                }
                let status = clang
                    .args(["-c", src, "-o"])
                    .arg(&obj)
                    .status()
                    .expect("failed to spawn clang");
                if !status.success() {
                    panic!("clang failed assembling {src}");
                }
                println!("cargo:rustc-link-arg={}", obj.display());
            }
            println!("cargo:rerun-if-changed=src/arch/aarch64/linker.ld");

            // Build every boot server as a freestanding EL0 ELF, pack them into
            // the MXBI boot-image archive, and emit `BOOT_IMAGE_PATH` for
            // `boot_image` to `include_bytes!` (slice 4.2, generalizing the
            // slice-3.4 single-VM embed).
            build_boot_image(&out_dir, stubs);
        }
        "x86_64" => {
            // Phase 8 territory -- nothing to assemble yet.
        }
        other => panic!("unsupported target arch: {other}"),
    }
}

/// One C program on the root filesystem: a row of [`C_PROGRAMS`].
struct CProgram {
    /// The program's directory under `userland/`, its output directory under
    /// `target/`, and the name its ELF is linked under.
    name: &'static str,
    /// Where it is installed in the root filesystem image — a
    /// `kernel_shared::rootfs` constant, so the battery that execs it and the
    /// image that holds it cannot name two different paths.
    install: &'static str,
}

/// Every C program the build installs on the root filesystem (pre-Phase-7
/// chunk 7, spec U1). **Adding one is a directory and a row here**: its sources
/// are every `*.c` directly in `userland/<name>/` ([`c_sources`]), and
/// everything that used to name `hello` and `fileio` — the flavour decision,
/// the SDK and `worker` warnings, the brand gate, the ceiling check and
/// [`build_rootfs`] — iterates this table.
///
/// Table order is manifest order, so it decides the programs' inode and zone
/// numbers in the image: append, do not reorder.
///
/// A row's name is also a directory directly under `target/`, so it may not be
/// one cargo or this build already owns ([`assert_c_program_names`]).
const C_PROGRAMS: &[CProgram] = &[
    // The first C program (slice 5.6).
    CProgram {
        name: "hello",
        install: minixrs_kernel_shared::rootfs::ROOTFS_HELLO_PATH,
    },
    // The C file-I/O proof (pre-Phase-6 chunk 5).
    CProgram {
        name: "fileio",
        install: minixrs_kernel_shared::rootfs::ROOTFS_FILEIO_PATH,
    },
    // The program of two source files (pre-Phase-7 chunk 7, spec U9):
    // `main.c` and `print.c`, with `print.h` between them.
    CProgram {
        name: "args",
        install: minixrs_kernel_shared::rootfs::ROOTFS_ARGS_PATH,
    },
    // The process proof (pre-Phase-7 chunk 8, spec P10): `fork`, `execve`
    // with arguments, `waitpid` and `kill` from C. The battery execs it once,
    // after its rotation.
    CProgram {
        name: "spawn",
        install: minixrs_kernel_shared::rootfs::ROOTFS_SPAWN_PATH,
    },
    // The descriptor proof (slice 7.1, spec X11): `fork` and a shared offset,
    // `dup` / `dup2` / `dup3` / `fcntl`, and close-on-exec, from C. The
    // battery execs it twice, after its rotation: once bare, and once as
    // `fds check …` from its `fd.cloexec` probe.
    CProgram {
        name: "fds",
        install: minixrs_kernel_shared::rootfs::ROOTFS_FDS_PATH,
    },
];

/// A [`C_PROGRAMS`] row as built: the bytes that go into the image.
struct BuiltC {
    name: &'static str,
    install: &'static str,
    /// What is brand-checked, measured against `VFS_EXEC_MAX` and installed:
    /// `target/<name>/<name>.stripped` for a real C build, the `worker` ELF in
    /// the fallback.
    bytes: Vec<u8>,
    /// Size of the linked, unstripped `target/<name>/<name>`; `None` in the
    /// `worker` fallback, where nothing was linked or stripped here.
    unstripped_len: Option<usize>,
}

/// Directories directly under `target/` that are not a C program's to take:
/// cargo's own profile and bookkeeping directories, and the ones this build
/// and its tools write. (`aarch64-…` and `x86_64-…` target directories are
/// refused by prefix.)
const RESERVED_TARGET_DIRS: &[&str] = &[
    "debug",
    "release",
    "doc",
    "tmp",
    "package",
    "minixrs-user",
    "musl-sysroot",
    "musl-build",
    "gen-c-headers",
];

/// Refuse a [`C_PROGRAMS`] row whose name cannot be its output directory.
///
/// A program's objects, its linked ELF and its stripped copy land in
/// `target/<name>/`, so a row named `release` would write into cargo's profile
/// directory and one named `musl-sysroot` into the sysroot. Also refused: an
/// empty name, one with a `/` (no longer one directory under `target/`) and
/// one beginning with `.`. Run before anything is built, in every flavour.
fn assert_c_program_names() {
    for program in C_PROGRAMS {
        let name = program.name;
        let reserved = RESERVED_TARGET_DIRS.contains(&name)
            || name.starts_with("aarch64-")
            || name.starts_with("x86_64-");
        assert!(
            !name.is_empty() && !name.contains('/') && !name.starts_with('.') && !reserved,
            "the `C_PROGRAMS` row named `{name}` cannot be built: its output directory is \
             `target/{name}/`, and the name is empty, holds a `/`, begins with `.`, or is a \
             directory cargo or this build already owns under `target/` \
             ({RESERVED_TARGET_DIRS:?}, `aarch64-*`, `x86_64-*`). Rename the program."
        );
    }
}

/// The table's names as one list, for the host-side warnings.
fn c_program_names() -> String {
    C_PROGRAMS
        .iter()
        .map(|program| program.name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Which toolchain built the C programs ([`C_PROGRAMS`]), in strict
/// preference order. One flavor per build, applied to every C program.
///
/// `Musl` is **not** a fallback, and the distinction matters. CI's blocking
/// `qemu-smoke` job cannot install an SDK — an LLVM build is hours — while
/// `tests/qemu-boot.expected` *requires* the C markers, so the in-tree
/// `tools/build-musl.sh` sysroot is that gate's real dependency and has to keep
/// working. Selection is genuinely three-way: SDK, then in-tree musl, then no C
/// toolchain at all.
///
/// Only `Worker` is a fallback, and only it loses markers.
enum HelloFlavor {
    /// `$MINIXRS_SDK` (M3): one `clang --target=aarch64-unknown-minixrs` call
    /// does the whole job. Carries the prefix and the sysroot stamp for the
    /// host-side report — the boot log cannot distinguish flavors.
    Sdk { prefix: PathBuf, stamp: String },
    /// `target/musl-sysroot` (slice 5.6): the stand-in triple
    /// `aarch64-unknown-linux-musl`, `userland/c-program.ld`, and an explicit
    /// `rust-lld` line.
    Musl,
    /// No C toolchain: the `worker` ELF packed *under the name* of every
    /// [`C_PROGRAMS`] row.
    Worker,
}

/// The `-D` defines that give `user_stub.S` its five endpoints (pre-Phase-7
/// chunk 4, spec M7). The stubs address A, B, PM, VM and `SYSTEM` by boot
/// endpoint, and until this chunk the file carried the numbers as literals with
/// nothing tying them to `kernel-shared/src/com.rs` — so a new boot slot, which
/// moves the stubs' slots, had to be followed there by hand (slice 6.10 did).
/// Computed here from the same constants the kernel uses, they cannot drift, and
/// `user_stub.S` refuses to assemble without them rather than fall back.
fn stub_endpoint_defines() -> [String; 5] {
    use minixrs_kernel_shared::com::{
        PM_PROC_NR, STUB_A_PROC_NR, STUB_B_PROC_NR, SYSTEM, VM_PROC_NR, boot_endpoint,
    };
    [
        ("ENDPOINT_A", STUB_A_PROC_NR),
        ("ENDPOINT_B", STUB_B_PROC_NR),
        ("ENDPOINT_PM", PM_PROC_NR),
        ("ENDPOINT_VM", VM_PROC_NR),
        ("ENDPOINT_SYS", SYSTEM),
    ]
    .map(|(name, nr)| format!("-D{name}={:#x}", boot_endpoint(nr)))
}

/// A `clang` invocation with the host's C environment scrubbed.
///
/// This is **required, not hygiene.** clang's driver folds `CPATH` and the
/// `*_INCLUDE_PATH` family into the *front* of the include search list — ahead of
/// its own resource dir and ahead of the sysroot — and `-nostdinc` does **not**
/// suppress them. On a machine with `C_INCLUDE_PATH` set, the search order for
/// `--target=aarch64-unknown-minixrs` really begins with that foreign directory:
///
/// ```text
///   $ clang -E -v --target=aarch64-unknown-minixrs -x c /dev/null
///    /Users/…/.wasmedge/include                    <- from C_INCLUDE_PATH, FIRST
///    …/toolchains/minixrs/lib/clang/22/include
///    …/toolchains/minixrs/sysroot/usr/include
/// ```
///
/// A foreign `errno.h` reachable there would shadow musl's, and phase-5 decision
/// D7 turns on the fork's errno *values* being the ones the kernel agrees with.
/// (The pre-SDK musl path leaks the same directory; it is harmless there only by
/// accident, because its explicit `-isystem` happens to sort ahead of it.)
/// `LIBRARY_PATH` and `SDKROOT` get the same treatment for the link step.
///
/// Same reflex as `build_server`'s `.env_remove("RUSTFLAGS")`: a cross build must
/// not inherit the host's idea of where things live.
fn clang_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    for var in [
        "CPATH",
        "C_INCLUDE_PATH",
        "CPLUS_INCLUDE_PATH",
        "OBJC_INCLUDE_PATH",
        "OBJCPLUS_INCLUDE_PATH",
        "LIBRARY_PATH",
        "SDKROOT",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

/// Build every boot server, pack the resulting ELFs into the MXBI boot-image
/// archive in `OUT_DIR`, and emit `BOOT_IMAGE_PATH` so `boot_image` can
/// `include_bytes!` it (slice 4.2). Generalizes the slice-3.4 single-VM embed.
///
/// The server list is the single source of truth for which servers boot and at
/// which proc number; the proc numbers must match `kernel-shared/src/com.rs`.
/// VM is built first so it takes ASID 1 and is enqueued first (its
/// `RECEIVE(ANY)` blocks immediately, matching the pre-4.2 boot behavior).
fn build_boot_image(out_dir: &std::path::Path, stubs: bool) {
    let manifest =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR unset"));
    let workspace = manifest.parent().expect("kernel manifest has no parent");

    // Libraries every server links against. Watched once (not per-server) so a
    // change re-runs build.rs and re-embeds. Each is watched as a directory so
    // cargo covers every submodule recursively — otherwise an edit to e.g. a new
    // `minixrs-ipc` module or DS request number would embed stale ELFs.
    for path in [
        workspace.join("minixrs-ipc/src"),
        workspace.join("server-rt/src"),
        workspace.join("drivers/driver-rt/src"),
        workspace.join("kernel-shared/src"),
        workspace.join("minixrs-abi-note/src"),
        workspace.join("tools/targets/aarch64-unknown-minixrs.json"),
    ] {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    // (cargo package, crate dir, boot proc number). Proc numbers come from
    // `kernel-shared/src/com.rs`; the archive carries them so the loader writes
    // the right proc slot. `worker` is packed with proc_nr -1
    // (`com::EXEC_ONLY_PROC_NR`): it is not a boot server — the loader skips any
    // negative proc_nr — but it is resolvable by name for `SYS_EXEC` (slice 4.7).
    let servers: [(&str, std::path::PathBuf, i32); 18] = [
        ("minixrs-vm", workspace.join("servers/vm"), 7), // VM_PROC_NR
        ("minixrs-ds", workspace.join("servers/ds"), 5), // DS_PROC_NR
        // **This ordering is load-bearing, and it is a chain, not a preference.**
        // DS must come second, with only VM before it (see this function's doc
        // comment), so every later server's `DS_PUBLISH` lands. After
        // that, each server has to reach its receive loop before its first client
        // does a `DS_RETRIEVE`, because publish-before-retrieve is not guaranteed
        // by construction — it holds only because the archive is packed in this
        // order. The chain as of slice 5.9 is:
        //
        //     ds  <  tty  <  memory  <  mfs  <  vfs  <  pm
        //
        // TTY and MEM before VFS (their client: `mem.ds` is VFS's lookup; MFS
        // has not looked `memory` up since pre-Phase-7 chunk 9 retired the
        // ramdisk root), **MFS before VFS** (VFS's `fs.ds` lookup), and —
        // since slice 5.9 made PM a client of VFS for `VFS_EXEC_STAGE` —
        // **VFS before PM** (PM's `vfs.ds` lookup). Each of those lookups has
        // a `boot_endpoint` fallback and a distinguishable diag line, so a
        // regression here turns CI red on the `mem.ds ok` / `fs.ds ok` /
        // `vfs.ds ok` markers specifically rather than hanging.
        //
        // virtio-blk sits **after memory and before mfs**, and since slice 6.3
        // that is load-bearing: `vblk` publishes its name in `init_fresh` and
        // MFS's root-device lookup must find it (`vblk < mfs`). This lookup
        // has no fallback: a miss is `[diag mfs] bdev.root FAIL vblk=absent`,
        // which every marker set forbids, and MFS mounts nothing.
        //
        // virtio-console sits **directly after virtio-blk**, and the one link
        // it adds to the chain is `vcon < vfs` (slice 6.6): `vcon` publishes
        // its name unconditionally in `init_fresh`, and VFS resolves it in its
        // prologue. That lookup has a `boot_endpoint` fallback and a
        // distinguishable line — `vcon.ds ok` / `vcon.ds FAIL … fallback=…` —
        // so a lookup that misses turns that one marker red and nothing else.
        // **The marker does not police this row's position**, though: moved
        // after `vfs`, the lookup still succeeded (6.6's mutation 10), because
        // it is VFS's fourth blocking call and `vcon` has published by then.
        // The order is kept for the reason the chain exists, not because a
        // boot proves it. Its bring-up waits on no completion, so nothing constrains it
        // against `mfs`.
        //
        // virtio-input sits **directly after virtio-console** (slice 6.8), and
        // needs two links. `ds < vinput`: it publishes its name unconditionally
        // in `init_fresh`. `vinput < vfs`: VFS's prologue sends it one
        // `CDEV_READ` (the `kbd.deny` probe), a blocking call on a peer it
        // names by boot endpoint, with no DS lookup and so no fallback line —
        // a `vinput` that has not reached its receive loop simply keeps VFS
        // waiting until it has, so the row's place is kept for the reason the
        // chain exists, as `vcon`'s is, and no marker polices it. Nothing looks
        // `vinput` up in DS: TTY, its one client, is packed *before* it and
        // names it by boot endpoint too, sending nothing until `vinput`'s
        // first `NOTIFY` (spec K7), so there is no `vinput < tty` link. The
        // chain is now
        //
        //     ds  <  tty  <  memory  <  vblk  <  mfs  <  vfs  <  pm
        //                                  vcon  <  vfs
        //                                vinput  <  vfs
        //
        // virtio-net sits **directly after virtio-input** (slice 6.9), and its
        // one link is `ds < vnet`: it publishes its name unconditionally in
        // `init_fresh`. Nothing else constrains it. It has no request band
        // (phase decision H10), so nothing sends it anything — no prologue
        // probe, no DS lookup, no client — and its bring-up waits on no other
        // server. The chain gains only
        //
        //     ds  <  vnet
        //
        // virtio-gpu sits **directly after virtio-net** (slice 6.10) and has
        // no link at all: it does not publish to DS, nothing sends it a
        // request and nothing looks it up; TTY notifies it by boot endpoint
        // (G8), which needs no DS and no order. The chain gains nothing.
        ("minixrs-tty", workspace.join("drivers/tty"), 4), // TTY_PROC_NR
        ("minixrs-memory", workspace.join("drivers/memory"), 3), // MEM_PROC_NR
        (
            "minixrs-virtio-blk",
            workspace.join("drivers/virtio-blk"),
            11,
        ), // VBLK_PROC_NR
        (
            "minixrs-virtio-console",
            workspace.join("drivers/virtio-console"),
            12,
        ), // VCON_PROC_NR
        (
            "minixrs-virtio-input",
            workspace.join("drivers/virtio-input"),
            13,
        ), // VINPUT_PROC_NR
        (
            "minixrs-virtio-net",
            workspace.join("drivers/virtio-net"),
            14,
        ), // VNET_PROC_NR
        (
            "minixrs-virtio-gpu",
            workspace.join("drivers/virtio-gpu"),
            15,
        ), // VGPU_PROC_NR
        ("minixrs-mfs", workspace.join("fs/mfs"), 6),      // MFS_PROC_NR
        ("minixrs-vfs", workspace.join("servers/vfs"), 1), // VFS_PROC_NR
        ("minixrs-sched", workspace.join("servers/sched"), 9), // SCHED_PROC_NR
        ("minixrs-rs", workspace.join("servers/rs"), 2),   // RS_PROC_NR
        ("minixrs-pm", workspace.join("servers/pm"), 0),   // PM_PROC_NR
        ("minixrs-init", workspace.join("userland/init"), 10), // INIT_PROC_NR — PID 1
        // The proof battery (pre-Phase-7 chunk 6): everything `init` used to
        // prove, in a program `init` forks and execs by this module name.
        // Exec-only like `worker` — it is not a boot process, and not on the
        // root filesystem either.
        ("minixrs-battery", workspace.join("userland/battery"), -1), // EXEC_ONLY_PROC_NR
        ("minixrs-worker", workspace.join("userland/worker"), -1),   // EXEC_ONLY_PROC_NR
        // The user VA map's regression fixture (pre-Phase-6 chunk 2): a ~2 MiB
        // `.bss` puts its last PT_LOAD's span across 0x0020_0000, where the old
        // map's initial stack page sat. Packed exec-only like `worker` — a module
        // name needs no rootfs inode, so a multi-MiB image costs the archive its
        // headers and nothing else.
        ("minixrs-bigprog", workspace.join("userland/bigprog"), -1), // EXEC_ONLY_PROC_NR
    ];

    let mut modules: Vec<(i32, String, Vec<u8>)> = Vec::with_capacity(servers.len());
    // The `compiler_builtins` rlib the nested builds of **this run** used, as
    // each one's cargo reported it (spec U6), with the crate that reported it.
    // Every nested build shares one target directory and one `-Zbuild-std`
    // unit, so each should report the same file — and that is checked, not
    // assumed: a build that reports a different rlib from the one before it
    // is a panic below, so the file the musl flavour links is the one every
    // server of this run was built against.
    let mut builtins: Option<(&str, PathBuf)> = None;
    for (crate_name, crate_dir, proc_nr) in &servers {
        // Per-crate feature flags for the nested build, which has its own feature
        // resolution and inherits nothing from the kernel's.
        //
        //   * PM seeds mproc slots for the stubs, so it must agree with the
        //     kernel on whether they exist: when the kernel has `boot-stubs`,
        //     turn PM's on too; otherwise pass nothing, and PM's default is
        //     stub-free like the kernel's. Only PM (of the servers) seeds them.
        //   * MFS keeps its server half behind a `server` feature so the *format
        //     library* — which this very build script reaches through the
        //     `tools/mkfs-mfs` build-dependency — stays a one-dependency crate.
        //     Without this flag the nested build would produce a library and no
        //     ELF, and `build_server`'s existence assertion would fire.
        let extra: &[&str] = match *crate_name {
            "minixrs-pm" if stubs => &["--features", "boot-stubs"],
            "minixrs-mfs" => &["--features", "server"],
            _ => &[],
        };
        // TTY's renderer embeds its font with `include_bytes!` from `font/`,
        // beside `src` rather than under it (slice 6.7, F7), so `build_server`'s
        // watch on `src` does not cover it. The nested cargo tracks the file
        // itself; this line is what makes the *outer* build re-run and re-pack
        // when the font is swapped.
        if *crate_name == "minixrs-tty" {
            println!(
                "cargo:rerun-if-changed={}",
                crate_dir.join("font").display()
            );
        }
        let (elf, rlib) = build_server(crate_name, crate_dir, workspace, extra);
        if let Some((prev_crate, prev_rlib)) = &builtins {
            assert!(
                *prev_rlib == rlib,
                "the nested builds disagree on the compiler_builtins rlib: {prev_crate} \
                 reported {} and {crate_name} reported {}. One run's builds share a \
                 target directory and a `-Zbuild-std` unit, so the musl flavour has no \
                 single file to link until they agree.",
                prev_rlib.display(),
                rlib.display()
            );
        }
        builtins = Some((crate_name, rlib));
        let bytes = std::fs::read(&elf)
            .unwrap_or_else(|e| panic!("reading {crate_name} ELF {}: {e}", elf.display()));
        // Pack-time gate: refuse to embed an unbranded/foreign ELF. Runtime
        // enforcement in load_exec_image stays authoritative — exec-from-FS
        // (slice 5.9) bypasses this assertion entirely.
        if let Err(e) = minixrs_kernel_shared::brand::scan_brand(&bytes) {
            panic!("{}: missing/bad minixrs brand: {e:?}", elf.display());
        }
        let name = crate_name.strip_prefix("minixrs-").unwrap_or(crate_name);
        modules.push((*proc_nr, name.to_string(), bytes));
    }

    let (_, builtins) = builtins.expect("the server list is not empty");

    // The C programs ([`C_PROGRAMS`]). Each is built from the `*.c` files of
    // `userland/<name>/` rather than by cargo, and none is a boot-archive
    // module: they are packed only into the rootfs image below.
    //
    // With neither C toolchain available, fall back to packing the `worker` ELF
    // *under every program's name*. Presence-checking the SYSROOTS rather than
    // the musl submodule is deliberate: a fresh clone that ran `git submodule
    // update` but not `tools/build-musl.sh` would otherwise trigger a
    // multi-minute musl build from inside a cargo build script. The fallback
    // keeps every boot green with no feature flag — only the C programs' own
    // markers go missing.
    //
    // **One flavour for all of them.** Selection is presence-based (an SDK
    // prefix, then the in-tree sysroot), and nothing about it depends on the
    // program — one built with the SDK beside an in-tree neighbour would make
    // every row of the three-boot matrix test half of what it claims. So the
    // decision is made **once, here, before any program is built**, and every
    // row is then built by that flavour: there is no second decision that
    // could disagree with the first.
    let worker_bytes = modules
        .iter()
        .find(|(_, name, _)| name == "worker")
        .map(|(_, _, bytes)| bytes.clone())
        .expect("worker must be packed before the C-program fallback");
    assert_c_program_names();
    let c_flavor = select_c_flavor(workspace);
    let programs: Vec<BuiltC> = C_PROGRAMS
        .iter()
        .map(|program| {
            // Read in every flavour, the fallback included: the directory is
            // watched and an empty one is refused whichever toolchain is here.
            let sources = c_sources(workspace, program.name);
            let (bytes, unstripped_len) = match &c_flavor {
                HelloFlavor::Sdk { prefix, stamp } => {
                    let elf = build_c_sdk(prefix, workspace, program.name, &sources, stamp);
                    strip_c_program(&elf)
                }
                HelloFlavor::Musl => {
                    let elf = build_c_musl(workspace, program.name, &sources, &builtins);
                    strip_c_program(&elf)
                }
                HelloFlavor::Worker => (worker_bytes.clone(), None),
            };
            BuiltC {
                name: program.name,
                install: program.install,
                bytes,
                unstripped_len,
            }
        })
        .collect();

    // Which toolchain built them, reported **host-side only**. There is
    // deliberately no boot marker and no kernel change: the C markers are
    // byte-identical across the SDK and musl flavors, so the log physically
    // cannot distinguish them and these lines plus the host-side ELF checks are
    // what do.
    //
    // `Musl` stays silent on purpose. It is what every CI job builds, and warning
    // on the norm is how people learn to ignore build-script warnings — which
    // would cost us the two that actually mean something.
    let names = c_program_names();
    match &c_flavor {
        HelloFlavor::Sdk { prefix, stamp } => println!(
            "cargo::warning={names}: built with the minix.rs SDK at {} ({stamp})",
            prefix.display()
        ),
        HelloFlavor::Musl => {}
        HelloFlavor::Worker => println!(
            "cargo::warning=no C toolchain for the C programs ({names}); packing `worker` \
             under each name. Run tools/build-musl.sh for the in-tree musl sysroot, or \
             install the SDK and set $MINIXRS_SDK (slice 5.6 / P3c)."
        ),
    }

    for program in &programs {
        let name = program.name;
        // Same pack-time brand gate the servers get, on the bytes that are
        // installed — the **stripped** file (spec U4). So a strip that took the
        // note with it, or a regressed `crt1.c` brand block in a real C build,
        // is a *build* failure rather than a boot one.
        //
        // Note this is the *only* pack-time check the C programs get, and it is
        // not the gate for the copy that runs: slice 5.9 execs them out of the
        // filesystem, where the runtime `scan_brand` in `elf::load_into` is the
        // sole gate. It stays because the bytes checked here are the bytes
        // installed.
        if let Err(e) = minixrs_kernel_shared::brand::scan_brand(&program.bytes) {
            panic!("{name}: missing/bad minixrs brand: {e:?}");
        }

        // **No C program is packed as a boot-archive module** (slice 5.9).
        // `hello` was, from 5.6 until then, and keeping it would have made the C
        // markers unable to distinguish a boot-archive exec from a filesystem
        // one — the same bytes reach the console either way, which is the
        // 5.5/5.6 "byte-identical markers" trap. With the module gone, the copy
        // in the image below is the only one, so a C marker is *proof* that the
        // whole stage-and-grant chain worked. `worker` stays boot-embedded as the
        // name-form regression, which is why `EXEC_ONLY_PROC_NR` is still in use.
        //
        // The ceiling (spec U5): every row, on the installed bytes. VFS stages
        // the file whole, so one that does not fit cannot be exec'd at all.
        let origin = match program.unstripped_len {
            Some(len) => format!("stripped from {len} bytes"),
            None => "the `worker` fallback, installed as built".to_string(),
        };
        assert!(
            program.bytes.len() <= VFS_EXEC_MAX,
            "{name} installs at {} bytes ({origin}), past VFS's staging \
             buffer, `callnr::VFS_EXEC_MAX` ({VFS_EXEC_MAX}). Shrink the program, or \
             raise `callnr::VFS_EXEC_MAX` — it is the one constant that bounds this.",
            program.bytes.len(),
        );
    }

    // The root filesystem image (slice 5.7, decision D3): a MinixFS v3 image built
    // here and written to a file, which `tools/mkimage` copies into the root
    // partition of the boot disk. **It is not a boot-archive module**: it was one
    // from slice 5.7 until pre-Phase-7 chunk 9, when the kernel copied it into RAM
    // for the `memory` driver to serve, and that ramdisk root is retired. Every
    // module in the archive is a branded ELF again.
    //
    // The C programs' bytes are reused rather than building them a second time:
    // the list handed over is the one just brand-checked and measured, so what
    // was checked is what is installed. As of slice 5.9 the image is the *only*
    // copy, so this is the one that runs.
    let rootfs = build_rootfs(&programs);
    write_disk_image(out_dir, &rootfs);

    let archive = pack_mxbi(&modules);
    let archive_path = out_dir.join("boot_image.mxbi");
    std::fs::write(&archive_path, &archive).expect("writing boot-image archive");
    println!("cargo:rustc-env=BOOT_IMAGE_PATH={}", archive_path.display());
}

/// File name of the raw root filesystem image written beside the kernel ELF
/// (slice 6.3, spec B9). `tools/qemu-run.sh` is the other holder of this name.
const DISK_IMAGE_NAME: &str = "rootfs.img";

/// Write the root filesystem image to a file beside the kernel ELF (slice 6.3,
/// spec B9). Since slice 6.4 the file is not attached itself: `tools/qemu-run.sh`
/// hands it to `tools/mkimage` as `--root`, which copies it byte for byte into
/// the root partition of the GPT boot disk.
///
/// This file is the image's only destination: nothing else packs or copies it
/// (until pre-Phase-7 chunk 9 the boot archive carried the same bytes for a
/// ramdisk root).
///
/// It lands in the cargo profile directory — the one holding the kernel ELF the
/// runner is handed as `$1` — so the runner finds it as `$(dirname "$1")/rootfs.img`
/// and the image always belongs to the kernel being booted. `OUT_DIR` sits under
/// `<profile>/build/`, at a depth that depends on the cargo version
/// (`build/<pkg>-<hash>/out` or `build/<pkg>/<hash>/out`), so the profile
/// directory is found by walking up to `build` rather than by counting levels.
/// A build script writing outside `OUT_DIR` is unusual; the runner cannot learn
/// `OUT_DIR`, and the alternative is a second image builder that could drift
/// from this one.
fn write_disk_image(out_dir: &std::path::Path, image: &[u8]) {
    let profile_dir = out_dir
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
        .and_then(std::path::Path::parent)
        .expect("OUT_DIR is under <profile>/build/");
    let path = profile_dir.join(DISK_IMAGE_NAME);
    std::fs::write(&path, image)
        .unwrap_or_else(|e| panic!("writing the disk image {}: {e}", path.display()));
}

/// Build the MinixFS v3 root filesystem image (slice 5.7).
///
/// The image is a **fixed** 2 MiB regardless of its contents (see
/// `kernel_shared::rootfs::ROOTFS_IMAGE_BLOCKS`), so every size-derived boot
/// marker is a literal in every build configuration — including the one where
/// the C programs fell back to the 15 KB `worker` ELF.
///
/// The files that earn their place:
///
///   * the C programs (`programs`, one per [`C_PROGRAMS`] row, each at its
///     row's install path and in table order) — what slice 5.9 execs out of
///     the filesystem. Passed in rather than rebuilt: the caller built each
///     once, stripped it, brand-checked and size-checked it, and this image is
///     the only place it goes — no boot-archive copy has existed since 5.9
///     dropped the `hello` module. `/bin/hello` is the first C program;
///     `/bin/fileio` is the C file-I/O proof (pre-Phase-6 chunk 5), which
///     *creates* `/etc/seekhole` at runtime — why that file is not in the
///     manifest but is in `ROOTFS_RUNTIME_ZONES` / `ROOTFS_RUNTIME_INODES`;
///     `/bin/args` is the program of two source files (pre-Phase-7 chunk 7);
///     `/bin/spawn` is the process proof (pre-Phase-7 chunk 8), which execs
///     `/bin/args` with arguments; `/bin/fds` is the descriptor proof (slice
///     7.1), which execs itself.
///   * `/etc/motd` — a greppable line for slice 5.8's read proof, which needs a
///     file whose *contents* it can assert on rather than just its length.
///   * `/etc/pattern` — 40 KiB, and **mandatory rather than filler**. It is what
///     keeps the single-indirect zone arm (and mkfs's indirect writer) live in
///     *both* configurations: the real `hello` is ~129 KB installed (in-tree
///     musl) and needs the indirect block, but the fallback `worker` is 15 KB and fits inside the seven direct
///     zones, so without a constant-size file past that boundary the indirect path
///     would be dead code in exactly the configuration CI's non-QEMU jobs build.
///   * `/etc/boots` — one byte, `0`: the boot counter the battery reads and rewrites
///     (slice 6.4, spec P9). It is what a second boot of the same disk image
///     reads `1` from, and so the only file here that exists to be *different*
///     the next time the image is booted. One inode and one zone; the rewrite
///     truncates first, so it adds nothing to `ROOTFS_RUNTIME_ZONES`.
///
/// **Every path and every byte comes from `kernel_shared::rootfs`** as of slice
/// 5.8, not from literals here. The MFS server reads the same constants back over
/// BDEV and compares, so its `fs.selfcheck` / `fs.indirect` boot markers are a
/// *check* rather than a transcription — the failure mode where both sides get
/// edited together and the proof keeps passing while the content silently changed.
fn build_rootfs(programs: &[BuiltC]) -> Vec<u8> {
    use minixrs_kernel_shared::rootfs::{
        ROOTFS_BOOTS_INITIAL, ROOTFS_BOOTS_PATH, ROOTFS_DENY_PATH, ROOTFS_FULL_DIR,
        ROOTFS_FULL_ENTRIES, ROOTFS_HOLEY_HOLE, ROOTFS_HOLEY_LEN, ROOTFS_HOLEY_PATH,
        ROOTFS_LEAK_PROBES, ROOTFS_MOTD, ROOTFS_MOTD_PATH, ROOTFS_PATTERN_LEN, ROOTFS_PATTERN_PATH,
        ROOTFS_RUNTIME_INODES, ROOTFS_RUNTIME_ZONES, ROOTFS_SCRATCH_PATH, rootfs_holey_byte,
        rootfs_pattern_byte,
    };
    use minixrs_mkfs_mfs::Manifest;

    let pattern: Vec<u8> = (0..ROOTFS_PATTERN_LEN).map(rootfs_pattern_byte).collect();
    let holey: Vec<u8> = (0..ROOTFS_HOLEY_LEN).map(rootfs_holey_byte).collect();

    let mut manifest = Manifest::new();
    // The C programs first, in table order, where `hello` and `fileio` always
    // stood. A row appended to the table lands after them and ahead of
    // `/etc/motd`, so it moves the inode and zone numbers of every file below
    // -- which nothing names: the boot's markers are sizes, counts and
    // contents, never an inode number.
    for program in programs {
        manifest.add(program.install, program.bytes.clone());
    }
    manifest
        .add(ROOTFS_MOTD_PATH, ROOTFS_MOTD.to_vec())
        .add(ROOTFS_PATTERN_PATH, pattern)
        .add(ROOTFS_SCRATCH_PATH, Vec::new())
        // Slice 5.10b. `/etc/holey` is sparse: its first block is a hole, so a
        // write at position 0 assigns a zone without moving the file's size --
        // the only way to reach the `dirty` half of MFS's write-back condition,
        // since with no `lseek` every write runs forward and extends the file.
        .add_sparse(ROOTFS_HOLEY_PATH, holey, ROOTFS_HOLEY_HOLE)
        // The `EEXIST` probe's target, read by nothing else.
        .add(ROOTFS_DENY_PATH, Vec::new())
        // Slice 6.4: the boot counter, generation zero. Added after every file
        // that was already here, so those keep their inode and zone numbers.
        .add(ROOTFS_BOOTS_PATH, ROOTFS_BOOTS_INITIAL.to_vec());

    // `/full` ships exactly enough zero-length files that its single directory
    // block is full, so the one create the battery makes in it *must* allocate a second
    // directory zone. Without it, directory growth is an arm no QEMU boot
    // executes -- the failure mode `/etc/pattern` and the device-teardown
    // selftest exist to prevent. Names are formatted here rather than named in
    // `kernel-shared` because nothing at run time resolves them; only the count
    // is shared, and `rootfs.rs` const-asserts the arithmetic.
    for i in 0..ROOTFS_FULL_ENTRIES {
        manifest.add(format!("{ROOTFS_FULL_DIR}/f{i:02}"), Vec::new());
    }

    let img = minixrs_mkfs_mfs::build_image(&manifest)
        .unwrap_or_else(|e| panic!("building the root filesystem image: {e}"));

    // The scratch file ships empty, so every zone it ends up with is allocated by
    // MFS at *runtime*. Checked here, against the bytes just built, because it
    // cannot be settled anywhere else: the image's largest files are the C
    // programs, whose installed (stripped) sizes are a property of the
    // toolchain flavour (`hello` ~129 KB with in-tree musl and ~34 KB with the
    // SDK; `fileio` ~153 KB with in-tree musl, stdio and mallocng linked in,
    // and ~38 KB with the SDK; `args` ~132 KB and ~38 KB; `spawn` ~136 KB
    // with in-tree musl, not yet measured with the SDK; `fds` ~30 KB with
    // in-tree musl -- it links no stdio -- and not yet measured with the SDK;
    // all five ~15 KB in the sysroot-absent fallback), so
    // a unit test over a fixture manifest would be measuring something that is
    // not this image.
    // Without it, contents growing past the headroom is `ENOSPC` on the first
    // write and surfaces only as `fs.write FAIL short` in a QEMU boot.
    let free = minixrs_mkfs_mfs::verify::free_zones(&img)
        .expect("the image just built decodes its own layout");
    assert!(
        free >= ROOTFS_RUNTIME_ZONES,
        "the root image leaves {free} free zones, but the boot-time probes need \
         {ROOTFS_RUNTIME_ZONES} to grow at runtime. Its contents have outgrown \
         ROOTFS_IMAGE_BLOCKS -- raise that constant, or shrink what the image ships."
    );

    // The leak battery only proves anything if a *pre-fix* build would have run
    // out of zones before it finished: each failing write leaked one, so
    // `ROOTFS_LEAK_PROBES` of them must out-number every zone the image leaves
    // free. Checked here for the same reason as the two headroom asserts --
    // `kernel-shared` cannot know this number, because it depends on the sizes of
    // the C programs and so on the toolchain flavour. Without it, growing the image
    // turns the probe vacuous silently: `fs.leak ok` would print because the
    // battery never exhausted anything, not because nothing leaked.
    assert!(
        free < ROOTFS_LEAK_PROBES,
        "the root image leaves {free} free zones, but the leak battery only issues \
         {ROOTFS_LEAK_PROBES} failing writes. A build that leaked one zone per \
         failure would still have zones to spare, so `fs.leak ok` would prove \
         nothing -- raise ROOTFS_LEAK_PROBES above {free}."
    );

    let free = minixrs_mkfs_mfs::verify::free_inodes(&img)
        .expect("the image just built decodes its own layout");
    assert!(
        free >= ROOTFS_RUNTIME_INODES,
        "the root image leaves {free} free inodes, but the boot-time probes create \
         {ROOTFS_RUNTIME_INODES} files. Raise ROOTFS_NINODES."
    );

    img
}

/// Locate a usable minix.rs SDK (`$MINIXRS_SDK`), or `None`.
///
/// The prefix is `$MINIXRS_SDK` when set, else `$HOME/toolchains/minixrs`. That
/// default is **contractual**, not a guess — it is the layout tooling's
/// `docs/sysroot-layout.md` documents and the shape `cmake/minixrs.cmake` uses.
/// Nothing else about the SDK may be hard-coded here.
///
/// "Usable" is exactly three files: `bin/clang`, `sysroot/.stamp`, and
/// `sysroot/usr/lib/libc.a`. The crt objects, `libclang_rt.builtins.a` and the
/// `lib/clang/<ver>` resource dir are deliberately **not** probed — the driver
/// names those itself, and one driver invocation never mentions the version
/// component, which is tooling's rule: derive it, never hard-code the `22`. A
/// sysroot missing them is a *broken* SDK, and a broken SDK must fail loudly
/// rather than quietly demote to another flavor (see `build_c_sdk`).
///
/// An **explicitly set** but unusable `MINIXRS_SDK` warns once and falls through
/// — which is also how `MINIXRS_SDK=/nonexistent` forces the musl flavor. An
/// unset variable whose default prefix does not exist stays silent, since that is
/// the ordinary case for everyone without an SDK.
///
/// Asked **once per build**, by [`select_c_flavor`]: the answer must not differ
/// between C programs — nor should the warning print once per program — so no
/// program asks for itself.
fn usable_sdk() -> Option<PathBuf> {
    println!("cargo:rerun-if-env-changed=MINIXRS_SDK");

    let explicit = std::env::var_os("MINIXRS_SDK");
    let prefix = match &explicit {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from(std::env::var_os("HOME")?).join("toolchains/minixrs"),
    };

    // Watched **unconditionally**, exactly as the musl stamp is. Watching it only
    // when it exists looks like a free optimization — it would stop build.rs
    // re-running for the SDK-less builds that are the common case — but it would
    // break the documented flow "run tooling's build-sysroot.sh, then
    // `cargo kernel-aarch64`": a declared-but-missing rerun-if-changed path is
    // precisely what makes cargo notice the stamp *appearing*.
    let stamp = prefix.join("sysroot/.stamp");
    println!("cargo:rerun-if-changed={}", stamp.display());

    for path in [
        prefix.join("bin/clang"),
        stamp,
        prefix.join("sysroot/usr/lib/libc.a"),
    ] {
        if !path.is_file() {
            if explicit.is_some() {
                println!(
                    "cargo::warning=MINIXRS_SDK is set to {} but {} is missing; \
                     falling back to the in-tree musl sysroot.",
                    prefix.display(),
                    path.display()
                );
            }
            return None;
        }
    }
    Some(prefix)
}

/// Pick the one flavor every C program of this build is built with: the SDK if
/// one is usable, else the in-tree musl sysroot, else none at all
/// (`HelloFlavor::Worker`, and the caller substitutes the `worker` ELF).
///
/// Decided by **presence** alone, before any program is built, and nothing here
/// knows a program's name — which is what keeps one decision per build applying
/// to all of them. A flavor that then fails to build a program panics; it is
/// never demoted to the next one.
fn select_c_flavor(workspace: &std::path::Path) -> HelloFlavor {
    if let Some(prefix) = usable_sdk() {
        let stamp_path = prefix.join("sysroot/.stamp");
        let stamp = std::fs::read_to_string(&stamp_path)
            .unwrap_or_else(|e| panic!("reading the SDK stamp {}: {e}", stamp_path.display()))
            .trim()
            .to_string();
        return HelloFlavor::Sdk { prefix, stamp };
    }

    // The in-tree sysroot is usable when its stamp and its libc are both there.
    // A missing or stale one is `Worker`, deliberately **not** a build of the
    // sysroot: that is `tools/build-musl.sh`'s job, and kicking off a
    // multi-minute musl build from inside a cargo build script would turn a
    // fresh clone's first `cargo kernel-aarch64` into a mystery. The stamp is
    // watched whether or not it exists, so the build re-runs when it appears.
    let sysroot = workspace.join("target/musl-sysroot");
    let stamp = sysroot.join(".stamp");
    println!("cargo:rerun-if-changed={}", stamp.display());
    if stamp.is_file() && sysroot.join("lib/libc.a").is_file() {
        HelloFlavor::Musl
    } else {
        HelloFlavor::Worker
    }
}

/// The sources of the C program `name`: every `*.c` directly in
/// `userland/<name>/`, sorted by file name (spec U1).
///
/// Sorted, so the compile and link order — and with it the linked image — does
/// not depend on the order the filesystem lists a directory in. The directory
/// itself is what is watched: cargo scans a watched directory's whole contents,
/// so a new, removed or edited `.c` **or `.h`** re-runs the build, which a
/// watch on the files found today would not do for a file added tomorrow.
///
/// A file whose name begins with `.` is not a source, whatever it ends in:
/// macOS writes an AppleDouble `._main.c` beside a `main.c` on some
/// filesystems and editors leave dot-prefixed temporaries, and neither is C.
/// (The directory watch still sees them, so one appearing re-runs the build
/// and changes nothing.)
///
/// A directory with no `.c` is a panic naming it — a [`C_PROGRAMS`] row whose
/// name is misspelt, or whose sources were never added.
fn c_sources(workspace: &std::path::Path, name: &str) -> Vec<PathBuf> {
    let dir = workspace.join("userland").join(name);
    println!("cargo:rerun-if-changed={}", dir.display());

    let mut sources: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("reading the C program directory {}: {e}", dir.display()))
        .map(|entry| {
            entry
                .unwrap_or_else(|e| panic!("reading an entry of {}: {e}", dir.display()))
                .path()
        })
        .filter(|path| {
            let hidden = path
                .file_name()
                .is_some_and(|file| file.to_string_lossy().starts_with('.'));
            !hidden && path.is_file() && path.extension().is_some_and(|ext| ext == "c")
        })
        .collect();
    sources.sort();
    assert!(
        !sources.is_empty(),
        "the C program `{name}` has no `.c` source directly in {}; a `C_PROGRAMS` row \
         needs at least one",
        dir.display()
    );
    sources
}

/// Write the installed copy of a linked C program and return its bytes with the
/// linked file's size: `<elf>.stripped`, by the pinned Rust toolchain's
/// `llvm-strip --strip-all` (spec U4).
///
/// The linked `target/<name>/<name>` is left as it is — unstripped, for
/// `llvm-nm` and `llvm-objdump` — and it is the stripped bytes that are
/// brand-checked, measured against `VFS_EXEC_MAX` and installed. `--strip-all`
/// removes `.symtab`, `.strtab` and any debug sections, none of which is in a
/// `PT_LOAD`; the three `PT_LOAD`s, the mapped program headers `AT_PHDR` points
/// at and `.note.minixrs.ident` (in the read-only `PT_LOAD`) are untouched,
/// and the caller's brand gate would refuse a strip that lost the note.
///
/// **One strip tool for both flavours**, found as `rust-lld` is (`llvm-tools`
/// is a pinned component): the SDK flavour does not use its own `llvm-strip`,
/// so the two flavours' installed files differ only by the toolchain that
/// compiled and linked them, and nothing here writes inside the SDK prefix —
/// the output lands beside the ELF, under `target/<name>/`.
fn strip_c_program(elf: &std::path::Path) -> (Vec<u8>, Option<usize>) {
    let mut stripped = elf.as_os_str().to_owned();
    stripped.push(".stripped");
    let stripped = PathBuf::from(stripped);

    let strip = rustlib_bin("llvm-strip").expect(
        "llvm-strip not found in the Rust sysroot (the `llvm-tools` component of the \
         pinned toolchain)",
    );
    let status = Command::new(&strip)
        .arg("--strip-all")
        .arg("-o")
        .arg(&stripped)
        .arg(elf)
        .status()
        .unwrap_or_else(|e| panic!("running {}: {e}", strip.display()));
    assert!(status.success(), "llvm-strip failed on {}", elf.display());

    let unstripped_len = std::fs::metadata(elf)
        .unwrap_or_else(|e| panic!("reading the size of {}: {e}", elf.display()))
        .len();
    let bytes =
        std::fs::read(&stripped).unwrap_or_else(|e| panic!("reading {}: {e}", stripped.display()));
    (bytes, Some(unstripped_len as usize))
}

/// Build `userland/<name>` with the minix.rs SDK: **one** driver invocation that
/// compiles and links, on the real triple.
///
/// ```text
///   <sdk>/bin/clang --target=aarch64-unknown-minixrs -O2 -Wall -Wextra -Werror \
///       -I userland/<name> -o target/<name>/<name> userland/<name>/*.c
/// ```
///
/// with every source of the program on the one line, in sorted order — a
/// program of several files is still one driver call (spec U2), never an
/// object per source and a link. `-I` is the program's own directory, so it may
/// carry its own headers (spec U1).
///
/// That is the entire command, and the absences are the milestone. The patched
/// driver supplies, from the triple alone: `-static`; `--image-base=0x100000`
/// (patch 0006, which is why this flavor needs no linker script); `-z
/// max-page-size=4096 -z separate-loadable-segments` (decision D13 — 4 KiB pages
/// and no two `PT_LOAD`s sharing one, because the kernel's loader maps
/// segment-by-segment with per-segment permissions); `crt1.o`/`crti.o`/`crtn.o`
/// and `-lc` out of `<sdk>/sysroot/usr/lib`; and `libclang_rt.builtins.a` from
/// its own resource dir, which is where this flavor gets the soft-float
/// `binary128` helpers that `build_c_musl` has to scrape out of a nested
/// `compiler_builtins` rlib.
///
/// So there is no `-T`, `-nostdinc`, `-isystem`, `--sysroot`, `-L`, `-static`,
/// `-ffreestanding`, explicit crt object, builtins rlib, or separate `rust-lld`
/// step — and no `-std=` either, since the musl path passes none and both
/// flavors should stay on one dialect. Tooling's rule applies:
/// **anything that has to be added back here is a bug to fix in the fork, not a
/// flag to paper over.**
///
/// Once the SDK is usable, every failure is a `panic!` and never a demotion to
/// `HelloFlavor::Musl`. The boot markers are byte-identical across flavors, so a
/// silent demotion would turn "your patched clang regressed" into "nothing looks
/// wrong" — the one outcome that makes this whole path untestable.
///
/// Returns the path of the linked, **unstripped** ELF, `target/<name>/<name>`;
/// [`strip_c_program`] makes the installed copy from it.
fn build_c_sdk(
    prefix: &std::path::Path,
    workspace: &std::path::Path,
    name: &str,
    sources: &[PathBuf],
    stamp: &str,
) -> PathBuf {
    let clang = prefix.join("bin/clang");
    let include = workspace.join("userland").join(name);
    let out = workspace.join(format!("target/{name}"));
    std::fs::create_dir_all(&out).unwrap_or_else(|e| panic!("creating {}: {e}", out.display()));
    let elf = out.join(name);

    let status = clang_command(&clang)
        .args([
            "--target=aarch64-unknown-minixrs",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-I",
        ])
        .arg(&include)
        .arg("-o")
        .arg(&elf)
        .args(sources)
        .status()
        .unwrap_or_else(|e| panic!("failed to spawn {}: {e}", clang.display()));

    if !status.success() {
        panic!(
            "the minix.rs SDK failed to build userland/{name}.\n\
             \x20 SDK prefix: {prefix}\n\
             \x20 SDK stamp:  {stamp}\n\
             A usable SDK never falls back to the in-tree musl sysroot: the boot \
             markers are byte-identical across flavors, so demoting here would \
             report a regressed toolchain as a healthy build.\n\
             Reproduce with the driver's own view of the link:\n\
             \x20 {clang} -### --target=aarch64-unknown-minixrs -O2 -Wall -Wextra \
             -Werror -I {include} -o /dev/null {srcs}\n\
             To build against the in-tree musl sysroot instead, point the variable \
             at nothing:\n\
             \x20 MINIXRS_SDK=/nonexistent cargo kernel-aarch64",
            prefix = prefix.display(),
            clang = clang.display(),
            include = include.display(),
            srcs = sources
                .iter()
                .map(|src| src.display().to_string())
                .collect::<Vec<_>>()
                .join(" "),
        );
    }

    elf
}

/// Build `userland/<name>` against the **in-tree musl sysroot**
/// (`tools/build-musl.sh` → `target/musl-sysroot`), returning the path of the
/// linked, **unstripped** ELF, `target/<name>/<name>`; [`strip_c_program`]
/// makes the installed copy from it.
///
/// This is the stand-in-triple flavor: `--target=aarch64-unknown-linux-musl`,
/// the hand-written `userland/c-program.ld` every C program shares, the
/// `compiler_builtins` rlib the nested builds reported, and a hand-assembled
/// `rust-lld` line. It is what CI's blocking `qemu-smoke` job builds, which
/// makes it a real dependency rather than a fallback: that job cannot install
/// an SDK, and `tests/qemu-boot.expected` requires the C markers.
///
/// **An object per source, one link** (spec U2): each of `sources` compiles to
/// `target/<name>/<stem>.o`, and one `rust-lld` line takes them all in the
/// order given (sorted, by [`c_sources`]). The link line is built from **this
/// run's** list and never from the objects found in the directory, so the `.o`
/// of a source since deleted or renamed stays where it is and is not linked.
///
/// The caller has already established that the sysroot is there
/// ([`select_c_flavor`]); from here every failure is a panic.
///
/// This is not a cargo crate — it is C sources and a linker script compiled
/// and linked here directly, because cargo has no notion of a C program linked
/// against a foreign libc. clang is already a hard build requirement (the
/// kernel's `.S` files go through it) and `rust-lld` ships with the pinned
/// toolchain, so no platform linker and no Homebrew LLVM are involved.
fn build_c_musl(
    workspace: &std::path::Path,
    name: &str,
    sources: &[PathBuf],
    builtins: &std::path::Path,
) -> PathBuf {
    let script = workspace.join("userland/c-program.ld");
    println!("cargo:rerun-if-changed={}", script.display());

    let sysroot = workspace.join("target/musl-sysroot");
    let sysroot_inc = sysroot.join("include");
    let lib = sysroot.join("lib");
    let include = workspace.join("userland").join(name);
    let out = workspace.join(format!("target/{name}"));
    std::fs::create_dir_all(&out).unwrap_or_else(|e| panic!("creating {}: {e}", out.display()));
    let elf = out.join(name);

    let mut objects: Vec<PathBuf> = Vec::with_capacity(sources.len());
    for src in sources {
        let stem = src
            .file_stem()
            .unwrap_or_else(|| panic!("C source {} has no file stem", src.display()));
        let mut obj_name = stem.to_owned();
        obj_name.push(".o");
        let obj = out.join(obj_name);

        // -nostdinc + -isystem <sysroot>/include: the fork's headers and nothing
        // else. The host libc must not creep in — its errno values differ. -I is
        // the program's own directory, for its own headers.
        let cc = clang_command("clang")
            .args(["--target=aarch64-unknown-linux-musl", "-nostdinc"])
            .arg("-isystem")
            .arg(&sysroot_inc)
            .arg("-I")
            .arg(&include)
            .args(["-ffreestanding", "-O2", "-Wall", "-Wextra", "-Werror", "-c"])
            .arg("-o")
            .arg(&obj)
            .arg(src)
            .status()
            .unwrap_or_else(|e| panic!("running clang for userland/{name}: {e}"));
        assert!(cc.success(), "clang failed to compile {}", src.display());
        objects.push(obj);
    }

    // musl's vfprintf pulls in soft-float binary128 helpers (__multf3,
    // __floatsitf, …): aarch64's `long double` is IEEE quad with no hardware
    // support, and musl's configure finds no runtime library on this host. The
    // pinned toolchain's own `compiler_builtins`, built for the custom target by
    // the server builds above, exports exactly those C-ABI names — so the
    // dependency is satisfied from the toolchain rather than by adding an
    // LLVM/compiler-rt build to the tree. (The *prebuilt* aarch64-unknown-none
    // rlib in the rustup sysroot does NOT export them; only the build-std one
    // does.) `builtins` is that rlib as the nested cargo of this run named it
    // (`compiler_builtins_rlib`), not a file found by looking in the build
    // directory — which holds one per toolchain it has ever been built with.
    let lld = rustlib_bin("rust-lld").expect("rust-lld not found in the Rust sysroot");
    let link = std::process::Command::new(&lld)
        .args(["-flavor", "gnu", "-T"])
        .arg(&script)
        .arg("-o")
        .arg(&elf)
        .arg(lib.join("crt1.o"))
        .arg(lib.join("crti.o"))
        .args(&objects)
        .arg(lib.join("libc.a"))
        .arg(builtins)
        .arg(lib.join("crtn.o"))
        // D13: 4 KiB pages, and no two PT_LOADs sharing a page — the kernel's
        // loader maps segment-by-segment with per-segment permissions.
        .args([
            "-z",
            "max-page-size=4096",
            "-z",
            "separate-loadable-segments",
        ])
        .status()
        .unwrap_or_else(|e| panic!("running rust-lld for userland/{name}: {e}"));
    assert!(link.success(), "rust-lld failed to link userland/{name}");

    elf
}

/// The `compiler_builtins` rlib a nested build used, read out of that build's
/// own `--message-format=json` stdout (spec U6); `None` when it reports none.
///
/// cargo prints one `compiler-artifact` line per unit, fresh or rebuilt, and
/// the one wanted is the line whose **target** is named `compiler_builtins`:
///
/// ```text
///   {"reason":"compiler-artifact","package_id":"…#compiler_builtins@0.1.160",…,
///    "target":{"kind":["lib"],…,"name":"compiler_builtins",…},…,
///    "filenames":["…/libcompiler_builtins-<hash>.rlib","…/libcompiler_builtins-<hash>.rmeta"],…}
/// ```
///
/// Three near-misses are refused by construction. The crate's **build script**
/// is a `compiler-artifact` of the same package whose target is named
/// `build-script-build`, so the name is looked for inside the `"target"` object
/// and not anywhere on the line (the package id carries the crate's name too).
/// The `.rmeta` sits beside the `.rlib` in `filenames`, so the extension is
/// checked. And a `build-script-executed` line names the package and an `out`
/// directory, so the reason is checked first.
///
/// By string search on the one line: `build.rs` has no JSON parser, and a crate
/// for it would be the lockfile's second third-party package. The price is that
/// this leans on cargo's compact one-line encoding and on a path free of `"`,
/// `,` and `]`. A backslash or a control character in the path would arrive
/// JSON-escaped (`\\`, `\u001f`) and is not unescaped here. Any of those gives
/// `None` or a path that is not a file, which the caller turns into a panic —
/// never a wrong pick. It never falls back to looking in the build directory:
/// that holds an rlib per toolchain it was ever built with, and picking one by
/// sort order is the guess this replaces.
fn compiler_builtins_rlib(cargo_stdout: &str) -> Option<PathBuf> {
    let mut found: Option<PathBuf> = None;
    for line in cargo_stdout.lines() {
        if !line.starts_with(r#"{"reason":"compiler-artifact","#) {
            continue;
        }
        // The target object holds no nested object, so it ends at the first `}`.
        let Some((_, target)) = line.split_once(r#""target":{"#) else {
            continue;
        };
        let target = target.split_once('}').map_or(target, |(object, _)| object);
        if !target.contains(r#""name":"compiler_builtins""#) {
            continue;
        }
        let (_, filenames) = line.split_once(r#""filenames":["#)?;
        let (filenames, _) = filenames.split_once(']')?;
        for file in filenames.split(',') {
            let file = file.trim_matches('"');
            if !file.ends_with(".rlib") {
                continue;
            }
            // Two different rlibs in one build's report is not a choice to make
            // here.
            if found
                .as_deref()
                .is_some_and(|prev| prev != std::path::Path::new(file))
            {
                return None;
            }
            found = Some(PathBuf::from(file));
        }
    }
    found
}

/// Path to a tool shipped in the Rust sysroot's `lib/rustlib/*/bin`.
fn rustlib_bin(name: &str) -> Option<PathBuf> {
    let sysroot = std::process::Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    let sysroot = PathBuf::from(String::from_utf8(sysroot.stdout).ok()?.trim());
    let rustlib = sysroot.join("lib/rustlib");
    for entry in std::fs::read_dir(&rustlib).ok()?.flatten() {
        let candidate = entry.path().join("bin").join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Build one user-space crate for the custom `aarch64-unknown-minixrs` target
/// (`tools/targets/aarch64-unknown-minixrs.json`, via `-Zbuild-std`) and return
/// the path to the produced ELF, with the `compiler_builtins` rlib this build
/// used — as cargo itself reported it ([`compiler_builtins_rlib`]), for the
/// musl flavour's link.
///
/// The `-T<user.ld>` link arg comes from each crate's own build.rs, cfg-gated
/// on `target_os = "minixrs"` — nothing is injected here. Inherited rustflags
/// are scrubbed instead, so the kernel's `-Tlinker.ld` (keyed on
/// `aarch64-unknown-none` in `.cargo/config.toml`, which the JSON target name
/// doesn't match anyway) or a developer's env can't leak in.
fn build_server(
    crate_name: &str,
    crate_dir: &std::path::Path,
    workspace: &std::path::Path,
    extra_args: &[&str],
) -> (PathBuf, PathBuf) {
    // One shared nested target dir (not per-crate): -Zbuild-std would otherwise
    // rebuild core+alloc once per crate per kernel build. Nested invocations run
    // sequentially from this script; cargo's own locking covers any overlap
    // with developer commands. Still separate from the outer `target/` root,
    // so nesting cargo here cannot deadlock on the kernel build's lock.
    let target_dir = workspace.join("target/minixrs-user");
    let target_json = workspace.join("tools/targets/aarch64-unknown-minixrs.json");

    // Rebuild + re-embed whenever this server's sources, linker script, manifest,
    // or own build script change. `src` is watched as a directory so submodules
    // (e.g. `servers/ds/src/registry.rs`) are covered — watching only `main.rs`
    // would silently embed a stale ELF after a submodule edit. `build.rs` is
    // watched because it emits the crate's `-T<user.ld>` link arg (M1): cargo
    // reruns the *nested* build for it, but only this line makes the *outer*
    // kernel build notice and re-pack.
    for path in [
        crate_dir.join("src"),
        crate_dir.join("user.ld"),
        crate_dir.join("Cargo.toml"),
        crate_dir.join("build.rs"),
    ] {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(workspace)
        .args(["build", "-p", crate_name, "--target"])
        .arg(&target_json)
        .args([
            "--release",
            // The pinned nightly gates `.json` target specs behind this flag.
            // It must be passed explicitly here: a developer's *global*
            // `~/.cargo/config.toml` may carry `[unstable] json-target-spec`
            // (RustRover needs it), which masks its absence locally while CI —
            // which has no such config — fails the nested build.
            "-Zjson-target-spec",
            // Custom target ⇒ no prebuilt core/alloc; `compiler-builtins-mem`
            // provides memcpy/memset (harmless if a future nightly defaults it).
            "-Zbuild-std=core,alloc",
            "-Zbuild-std-features=compiler-builtins-mem",
            // One JSON line per artifact on stdout, which is how this build
            // names the `compiler_builtins` rlib it used. The
            // `-render-diagnostics` form keeps compiler diagnostics as rendered
            // text on stderr rather than folding them into the JSON, so a
            // failing nested build still explains itself.
            "--message-format=json-render-diagnostics",
        ])
        .args(extra_args)
        .env("CARGO_TARGET_DIR", &target_dir)
        // The servers' -T<user.ld> now comes from each crate's own build.rs
        // (cfg-gated on target_os = "minixrs"); scrub any inherited rustflags
        // so the kernel's -Tlinker.ld (or a user's env) can't leak in.
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        // stdout is captured, never passed on: it is JSON now, and this script's
        // own stdout is where cargo reads `cargo:` directives. stderr is
        // inherited explicitly — `output()` would otherwise capture it too —
        // so the nested build's progress and diagnostics go where they always
        // went.
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn cargo for {crate_name}: {e}"));
    if !output.status.success() {
        panic!("building {crate_name} (server ELF) failed");
    }

    let elf = target_dir.join(format!("aarch64-unknown-minixrs/release/{crate_name}"));
    assert!(
        elf.exists(),
        "{crate_name} ELF missing at {}",
        elf.display()
    );

    // No message, or a path that is not a file, is a panic: the link must never
    // take an rlib nobody named.
    let builtins =
        compiler_builtins_rlib(&String::from_utf8_lossy(&output.stdout)).unwrap_or_else(|| {
            panic!(
                "the nested build of {crate_name} reported no single `compiler_builtins` \
                 rlib: no `compiler-artifact` message with target name \
                 `compiler_builtins` and one `.rlib` among its `filenames` on cargo's \
                 `--message-format=json` stdout. The message shape may have changed \
                 with the toolchain; see `compiler_builtins_rlib` in kernel/build.rs."
            )
        });
    assert!(
        builtins.is_file(),
        "the nested build of {crate_name} reported the `compiler_builtins` rlib {}, \
         which is not a file",
        builtins.display()
    );
    (elf, builtins)
}

/// Pack server ELFs into the minix.rs boot-image (MXBI) archive:
///
/// ```text
///   16-byte header: magic "MXBI" (LE u32), version, entry_count, total_size
///   entry_count × 32-byte records: { proc_nr:i32, offset:u32, len:u32, name:[u8;20] }
///   then the ELF payloads back-to-back, each at its recorded offset
/// ```
///
/// All multi-byte fields are little-endian (build host and aarch64 target are
/// both LE); `boot_image::BootImage` parses this with matching `from_le_bytes`.
fn pack_mxbi(modules: &[(i32, String, Vec<u8>)]) -> Vec<u8> {
    const MAGIC: u32 = 0x4942_584D; // "MXBI" as little-endian bytes M,X,B,I
    const VERSION: u32 = 1;
    const HDR_LEN: usize = 16;
    const REC_LEN: usize = 32;
    const NAME_LEN: usize = 20;

    let n = modules.len();
    let payload_start = HDR_LEN + n * REC_LEN;

    // Build the record table, assigning each payload an offset past the table.
    let mut offset = payload_start;
    let mut records = Vec::with_capacity(n * REC_LEN);
    for (proc_nr, name, bytes) in modules {
        let name_bytes = name.as_bytes();
        assert!(
            name_bytes.len() < NAME_LEN,
            "server name {name:?} too long for MXBI {NAME_LEN}-byte name field"
        );
        // The record's offset and length are u32 on the wire. These casts were
        // unchecked until slice 5.7 added a 1 MiB non-ELF blob to the archive —
        // the same latent-cast class the workspace's `checked_add` convention
        // exists to kill. A silent truncation here would produce an archive whose
        // table points into the middle of a payload.
        assert!(
            bytes.len() <= u32::MAX as usize,
            "MXBI module {name:?} is {} bytes, past the u32 length field",
            bytes.len()
        );
        assert!(
            offset <= u32::MAX as usize,
            "MXBI archive exceeds the u32 offset field at module {name:?}"
        );
        records.extend_from_slice(&proc_nr.to_le_bytes());
        records.extend_from_slice(&(offset as u32).to_le_bytes());
        records.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        let mut name_field = [0u8; NAME_LEN];
        name_field[..name_bytes.len()].copy_from_slice(name_bytes);
        records.extend_from_slice(&name_field);
        offset += bytes.len();
    }
    // The loop checks `offset` *before* adding the module's length, so the final
    // total is the one value it cannot have covered: the last module may start
    // inside the u32 range and end past it. `total_size` is itself a u32 header
    // field, so check it here or the cast below truncates the archive's own
    // recorded size while every per-record assert passes.
    assert!(
        offset <= u32::MAX as usize,
        "MXBI archive is {offset} bytes, past the u32 total-size field"
    );
    let total_size = offset;

    let mut archive = Vec::with_capacity(total_size);
    archive.extend_from_slice(&MAGIC.to_le_bytes());
    archive.extend_from_slice(&VERSION.to_le_bytes());
    archive.extend_from_slice(&(n as u32).to_le_bytes());
    archive.extend_from_slice(&(total_size as u32).to_le_bytes());
    archive.extend_from_slice(&records);
    for (_, _, bytes) in modules {
        archive.extend_from_slice(bytes);
    }
    assert_eq!(archive.len(), total_size, "MXBI archive size mismatch");
    archive
}
