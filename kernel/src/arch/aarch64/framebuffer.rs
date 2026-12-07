// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) 2025-2026 Kevin Barnard and minix.rs Contributors
//! The framebuffer the kernel accepted, if any (slice 6.7), and the GPU surface
//! it allocates when there is none (slice 6.10, G5).
//!
//! The kernel never draws: it decides once, at boot, whether Limine's first
//! framebuffer is one TTY may have (spec F2), and remembers the answer for
//! the consumers that all run later —
//!
//! 1. `mm::init_from_limine_memmap`, which keeps the framebuffer's pages out of
//!    the frame allocator (spec F5) — the reason [`init`] must run **before**
//!    the allocator is seeded;
//! 2. `userland::load_boot_server`'s TTY arm, which maps those pages at
//!    `uspace::FB_VA` (spec F3);
//! 3. `system::do_getinfo`'s `GET_FRAMEBUFFER`, which reports the geometry to
//!    TTY (spec F4), and its `GET_SCANOUT`, which reports a GPU surface's
//!    physical address to the GPU driver (6.10, G5).
//!
//! **The second source (6.10, G5).** When no firmware framebuffer was accepted
//! the kernel may provide one itself: [`gpu_surface_after_probe`], run once the
//! virtio probe has decided whether a GPU was assigned, reserves
//! `GPU_SURFACE_PAGES` contiguous frames, records them as the accepted
//! framebuffer with [`FbSource::Gpu`], and prints `[fb] gpu …`. The surface is
//! RAM, so it is mapped into TTY as normal memory; a firmware framebuffer is
//! mapped device, as before. The record's `source` is what tells them apart.
//!
//! All consumers read the one copy held here, so the range carved, the range
//! mapped and the geometry reported cannot disagree. The decisions themselves
//! are `kernel-shared::framebuffer::validate` and `gpu_surface`, which are
//! host-tested; this module is the static and the boot lines.

use core::cell::UnsafeCell;
use core::fmt::Write;

use minixrs_kernel_shared::framebuffer::{FbSource, Framebuffer, GPU_SURFACE_PAGES, gpu_surface};

use super::limine;

/// The framebuffer the kernel accepted and where it came from.
#[derive(Clone, Copy)]
pub struct Accepted {
    /// Geometry, format, physical address and page count.
    pub fb: Framebuffer,
    /// The bootloader's ([`FbSource::Firmware`]) or the kernel's own GPU
    /// surface ([`FbSource::Gpu`], whose physical address is `fb.pa`).
    pub source: FbSource,
}

/// What [`init`] and [`gpu_surface_after_probe`] recorded.
#[derive(Clone, Copy)]
struct State {
    /// `None` until [`init`] accepts a framebuffer or the surface step
    /// allocates one, and afterwards when neither happened.
    accepted: Option<Accepted>,
    /// Limine reported a framebuffer and `validate` refused it: `[fb] FAIL …`
    /// was printed, so the surface step must not print `[fb] none` as well.
    refused: bool,
}

#[repr(transparent)]
struct StateCell(UnsafeCell<State>);
// SAFETY: written only during single-threaded boot, at most twice — by `init`,
// before any reader runs, and by `gpu_surface_after_probe`, after the
// allocator seed (whose read has returned) and before the boot-server loader
// and every kernel call. Read-only from then on. Every reader copies the value
// out (`Copy`), so no reference is ever live across a write. The kernel is
// single-core and never touches this from interrupt context.
unsafe impl Sync for StateCell {}

static STATE: StateCell = StateCell(UnsafeCell::new(State {
    accepted: None,
    refused: false,
}));

/// What [`init`] found, kept by `kmain` until the allocator has been seeded and
/// the `[fb]` line can state how many pages were carved.
pub type Verdict = Result<Option<Framebuffer>, &'static str>;

/// Read and validate Limine's framebuffer and record it when accepted.
///
/// Allocates nothing. Call it before `mm::init_from_limine_memmap`, and pass
/// that function [`accepted`]'s range (spec F5: no frame may be handed out
/// before the framebuffer has been removed from the allocator).
///
/// SAFETY: must be called exactly once, single-threaded, before anything reads
/// [`accepted`].
pub unsafe fn init() -> Verdict {
    let verdict = limine::framebuffer();
    // SAFETY: caller's contract — single-threaded boot, the first writer, no
    // reader yet.
    unsafe {
        *STATE.0.get() = State {
            accepted: match verdict {
                Ok(Some(fb)) => Some(Accepted {
                    fb,
                    source: FbSource::Firmware,
                }),
                _ => None,
            },
            refused: verdict.is_err(),
        };
    }
    verdict
}

/// The framebuffer the kernel accepted — the firmware's or its own GPU
/// surface — or `None`: no display, a refused one, or nothing has run yet.
pub fn accepted() -> Option<Accepted> {
    // SAFETY: see `StateCell` — the value is `Copy`, so no reference outlives
    // this statement.
    unsafe { (*STATE.0.get()).accepted }
}

/// Print the firmware's `[fb]` boot line (spec F2): `[fb] ok …` or `[fb] FAIL
/// <condition>`. `carved` is the number of pages the allocator seed removed
/// from `MEMMAP_USABLE` entries for this framebuffer — 0 where the memory map
/// already reports the range as a framebuffer, as QEMU's does.
///
/// Limine reporting **no** framebuffer prints nothing here: since 6.10 the
/// kernel may still provide one, so `[fb] none` waits for
/// [`gpu_surface_after_probe`], which knows whether it did.
pub fn report(out: &mut impl Write, verdict: &Verdict, carved: u64) {
    let _ = match verdict {
        Ok(Some(fb)) => writeln!(
            out,
            "[fb] ok w={} h={} pitch={} r={} g={} b={} usable={} pa={:#x}",
            fb.width,
            fb.height,
            fb.pitch,
            fb.red_shift,
            fb.green_shift,
            fb.blue_shift,
            carved,
            fb.pa,
        ),
        Ok(None) => Ok(()),
        Err(condition) => writeln!(out, "[fb] FAIL {condition}"),
    };
}

/// Allocate the GPU surface when the firmware's framebuffer is not there and a
/// GPU was assigned (slice 6.10, G5), and print the line that settles the
/// framebuffer for this boot:
///
/// - a firmware framebuffer was accepted: nothing — it wins, and `[fb] ok …`
///   was printed at the seed;
/// - otherwise, `gpu_assigned`: reserve [`GPU_SURFACE_PAGES`] contiguous
///   frames (zeroed by `reserve_contiguous`, never on the free list), record
///   them with [`FbSource::Gpu`], and print `[fb] gpu w=… h=… pitch=… r=… g=…
///   b=… pages=… pa=…` (`pa=` last, firmware-dependent, as in F2);
/// - otherwise, if Limine reported none: `[fb] none`. A refused one already
///   printed `[fb] FAIL …`, and nothing more is said.
///
/// A refused firmware framebuffer does not stop the surface: the kernel then
/// has no framebuffer of its own to keep the GPU from, and TTY draws on the
/// surface.
///
/// Runs after `virtio_mmio::probe` (the surface depends on its verdict) and
/// before the first `free_frame` and the boot-server loader, which maps the
/// surface into TTY.
///
/// SAFETY: once, single-threaded boot, after the frame allocator and the HHDM
/// are up and after [`init`]; nothing may hold a reference into the state.
pub unsafe fn gpu_surface_after_probe(out: &mut impl Write, gpu_assigned: bool) {
    // SAFETY: caller's contract; a `Copy` read.
    let state = unsafe { *STATE.0.get() };
    if state.accepted.is_some() {
        return;
    }
    if !gpu_assigned {
        if !state.refused {
            let _ = writeln!(out, "[fb] none");
        }
        return;
    }
    let pages = usize::try_from(GPU_SURFACE_PAGES).expect("GPU surface page count fits a usize");
    let run = crate::mm::reserve_contiguous(pages)
        .expect("no contiguous run available for the GPU surface");
    // `reserve_contiguous` zeroed every frame through the HHDM, so the surface
    // starts black, which is what TTY's clear paints anyway.
    let fb = gpu_surface(run.addr()).expect("the GPU surface's run breaks a framebuffer rule");
    // SAFETY: caller's contract — single-threaded boot, no reference into the
    // state is live (the read above was a copy), and no reader runs until the
    // loader.
    unsafe {
        (*STATE.0.get()).accepted = Some(Accepted {
            fb,
            source: FbSource::Gpu,
        });
    }
    let _ = writeln!(
        out,
        "[fb] gpu w={} h={} pitch={} r={} g={} b={} pages={} pa={:#x}",
        fb.width, fb.height, fb.pitch, fb.red_shift, fb.green_shift, fb.blue_shift, fb.pages, fb.pa,
    );
}
