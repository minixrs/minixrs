// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
// minix.rs Microkernel
#![no_std]
#![no_main]

// The kernel builds for bare-metal targets only (`target_os = "none"`): the
// ELF-only `link_section` attributes, the `_start` entry path, the panic
// handler, and `build.rs`'s assembled `.S` objects all require it. Cargo.toml's
// `forced-target` pins this package to aarch64-unknown-none for every cargo
// invocation, so nothing ever host-compiles it and no module needs a `cfg`
// gate. This `compile_error!` states the invariant at the source (mirroring
// `arch/mod.rs`'s arch guard) and, with `build.rs`'s `cargo::error=`, is
// defense-in-depth should `forced-target` ever stop taking effect.
#[cfg(not(target_os = "none"))]
compile_error!(
    "minixrs-kernel is bare-metal only; build it with `cargo kernel-aarch64` \
     (or `--target aarch64-unknown-none`)"
);

mod arch;
mod boot_image;
mod clock;
mod ipc;
mod irq_hooks;
mod mm;
mod panic;
mod proc;
mod system;
mod uart;

use core::fmt::Write;

/// Scheduler tick rate (Hz). 100 Hz → 10 ms ticks, matching the classic
/// MINIX 3 cadence. Combined with the per-stub `quantum_ms = 5`, each task
/// gets ~50 ms of CPU before preemption.
const TICK_HZ: u64 = 100;

#[unsafe(no_mangle)]
extern "C" fn kmain() -> ! {
    // Map the devices the kernel itself touches, before anything touches
    // one. Under the base revision the kernel asks for, the HHDM holds
    // memory-map regions only, and no device is in one; `kmmio` installs
    // the PL011, the GIC and the virtio-mmio slots at `hhdm + phys`, where
    // their modules look for them. Nothing can be printed yet, so a refusal is kept and reported
    // below — the PL011's row is first, and a refusal of *that* row leaves
    // no way to say so.
    // SAFETY: the first statement of single-threaded boot, at EL1 on
    // Limine's tables with interrupts masked; the only call.
    let kmmio = unsafe { arch::aarch64::kmmio::init() };

    // Resolve the UART MMIO virtual address before any output: the HHDM
    // alias `kmmio` just mapped. If the PL011's own row was refused there is
    // no such mapping, so the base stays unset and `Uart` drops every write
    // — the panic below included — rather than faulting on each one.
    let hhdm = arch::limine_hhdm_offset().unwrap_or(0);
    let uart_mapped = match &kmmio {
        Ok(()) => true,
        Err(r) => r.window != arch::aarch64::kmmio::WINDOWS[0].name,
    };
    if uart_mapped {
        arch::set_uart_base(hhdm as usize + arch::PL011_PHYS_BASE);
    }

    arch::init();

    let mut con = uart::Uart::new();
    let _ = writeln!(con, "minix.rs booting on aarch64");

    if let Err(r) = kmmio {
        panic!("{r}");
    }

    // The loader must have granted the one base revision this kernel is
    // written for, and entered at EL1 (spec B7). Everything past this point
    // assumes that revision's entry state; an older loader would have booted
    // us under its own newest revision instead, and a newer protocol's EL2
    // entry is not supported. Checked here, not earlier, so it can be said:
    // every loader that gets this far has had the PL011 mapped by `kmmio`.
    let el = arch::aarch64::current_el();
    match arch::aarch64::limine::base_revision_granted() {
        Some(rev) if rev == arch::aarch64::limine::BASE_REVISION_WANTED && el == 1 => {
            let _ = writeln!(con, "[limine] base revision {rev} el={el}");
        }
        Some(rev) => panic!(
            "limine: base revision {rev} at EL{el}; this kernel needs revision {} at EL1",
            arch::aarch64::limine::BASE_REVISION_WANTED
        ),
        None => panic!(
            "limine: the loader did not grant base revision {} (it used {}); \
             it predates that revision — not the one external/limine/Makefile pins",
            arch::aarch64::limine::BASE_REVISION_WANTED,
            arch::aarch64::limine::base_revision_raw()
        ),
    }
    let _ = writeln!(con, "HHDM offset: {hhdm:#018x}");

    proc::init();
    let _ = writeln!(con);
    let _ = proc::dump_tables(&mut con);

    // Slice 3.1a: capture Limine's HHDM offset and populate the physical
    // frame allocator from the memmap. Both are prerequisites for the
    // address-space API (`arch::aarch64::addrspace::AddrSpace`) — which
    // slice 3.1b's `userland_bootstrap` now drives in earnest, one
    // AddrSpace per EL0 stub.
    //
    // Slice 6.7 (spec F5): the boot framebuffer is read and validated *first*,
    // and the allocator is seeded around it, so no frame that was ever handed
    // out can be part of the screen. Nothing between the two calls allocates —
    // `framebuffer::init` only reads Limine's response. The `[fb]` line waits
    // for the seed because it reports how many pages had to be carved. When
    // no firmware framebuffer was accepted there is no line here: since slice 6.10
    // (G5) the kernel may allocate a GPU surface instead, which needs the
    // virtio probe's verdict, so `userland_bootstrap` prints `[fb] gpu …` or
    // `[fb] none` after the probe.
    // SAFETY: single-threaded boot; the only call of `framebuffer::init`, and
    // nothing has read `framebuffer::accepted` yet.
    let fb_verdict = unsafe { arch::aarch64::framebuffer::init() };
    let fb_hole = arch::aarch64::framebuffer::accepted().map(|a| a.fb.range());
    // SAFETY: single-threaded boot; this is the only writer of HHDM_OFFSET
    // and the only initializer of the allocator.
    let fb_carved = unsafe {
        mm::set_hhdm_offset(hhdm);
        mm::init_from_limine_memmap(fb_hole)
    };
    arch::aarch64::framebuffer::report(&mut con, &fb_verdict, fb_carved);

    // Slice 2.4: bring up the interrupt controller and timer, populate two
    // EL0 stub tasks, enqueue them, and hand control to the scheduler.
    // SAFETY: single-threaded boot; DAIF still masked from Limine handoff.
    unsafe { arch::aarch64::gic::init() };
    // SAFETY: same; gic is configured first so the timer's PPI 27 is routable.
    unsafe {
        arch::aarch64::gic::enable_ppi(arch::aarch64::timer::INTID_VIRT_TIMER, 0x80);
    }
    // SAFETY: same; programs CNTV_TVAL_EL0 + CNTV_CTL_EL0.
    unsafe { arch::aarch64::timer::init(TICK_HZ) };

    let _ = writeln!(
        con,
        "\nentering EL0 stub tasks (preemption demo: A/B interleaved by timer)..."
    );

    // SAFETY: single-threaded boot context; no other reference into the
    // page-table arena, user pages, or stub proc slots exists. Bootstrap
    // populates both stub slots and enqueues them.
    unsafe { arch::userland_bootstrap() };

    // SAFETY: at least one proc is enqueued (we just enqueued two); first
    // eret transitions from EL1 boot context into EL0 user execution.
    unsafe { proc::sched::run() }
}
