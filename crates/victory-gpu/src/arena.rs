//! The pager arena's pages by what they hold (issue #148).
//!
//! `victory_hle`'s `pager_arena` serves the title's resource maps from one
//! block of window A, its pages mapped there and at the same place in window
//! B once for good. Every 64 KiB page of it holds a GPU (physical) chunk, a
//! CPU (virtual) chunk, or nothing: the allocator never puts the two kinds in
//! one page. It says so here at each hand-out and release ([`hold`]), so
//! that the GPU side can tell, by address in either window, what a page of
//! the arena is ([`kind`]).
//!
//! What it is for ([`gpu_only`]): the card reads only the GPU chunks. The
//! arena's pages are views at A and at B, so a refresh of a copy over B
//! guarded the CPU chunks' pages its range took in too, and with them their
//! pages at A, which the title writes all the time: at the pool of the boat
//! save (run pcb1-cnt) 257 protection changes and 115 write faults a frame
//! fell on CPU chunks' pages at A, 9.2 ms of all threads' time, a fifth of
//! all the write detection, for memory nothing of the card's reads.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

/// The arena's page.
const PAGE: usize = 64 << 10;

/// What an arena page holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Holds {
    /// Nothing handed out (free, or resting for a storage read).
    Nothing = 0,
    /// A GPU chunk of a resource map (a physical chunk).
    Gpu = 1,
    /// A CPU chunk of a resource map (a virtual chunk).
    Cpu = 2,
}

/// Whether the guards leave the arena's pages that hold no GPU chunk as they
/// are (`VICTORY_ARENA_GPU_ONLY=1`; A/B-able by that name): never made
/// read-only, never told as written, so never copied again. A copy that
/// takes one in (a window of B over a CPU chunk's page, or a free one) keeps
/// what it read there, which nothing of the card's reads: the title gives
/// the GPU side only its GPU chunks' addresses, and a page that comes to
/// hold one is told mapped anew at its hand-out (`victory_hle`'s
/// `pager_arena` `tell`), which takes what copies kept there with it.
pub(crate) fn gpu_only() -> bool {
    crate::titlewrite::asked_for!("VICTORY_ARENA_GPU_ONLY")
}

/// Whether the 64 KiB block at `at` is an arena page the card never reads:
/// it holds a CPU chunk or nothing (in either window).
#[inline]
pub(crate) fn unread(at: usize) -> bool {
    matches!(kind(at), Some((Holds::Cpu | Holds::Nothing, _)))
}

/// Diagnostics: `n` more blocks left as they were by [`gpu_only`].
#[cfg(feature = "diagnostics")]
pub(crate) fn left_out(n: u64) {
    LEFT_OUT.fetch_add(n, Relaxed);
}

/// Diagnostics, since the start: blocks the guards left as they were by
/// [`gpu_only`].
#[cfg(feature = "diagnostics")]
static LEFT_OUT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Blocks the guards left as they were by `VICTORY_ARENA_GPU_ONLY`, since
/// the start (0 without diagnostics).
pub fn arena_left_out() -> u64 {
    #[cfg(feature = "diagnostics")]
    {
        LEFT_OUT.load(Relaxed)
    }
    #[cfg(not(feature = "diagnostics"))]
    {
        0
    }
}

struct Arena {
    a: usize,
    b: usize,
    len: usize,
    pages: Box<[AtomicU8]>,
}

static ARENA: OnceLock<Arena> = OnceLock::new();

/// The arena is open: `len` bytes at `a` in window A and at `b` in window B,
/// nothing handed out yet.
pub fn arena_opened(a: usize, b: usize, len: usize) {
    let pages = (0..len / PAGE).map(|_| AtomicU8::new(Holds::Nothing as u8)).collect();
    let _ = ARENA.set(Arena { a, b, len, pages });
}

/// The arena pages over `[at, at + len)` (window A addresses) hold `what`
/// from now on.
pub fn arena_holds(at: usize, len: usize, what: Holds) {
    let Some(ar) = ARENA.get() else { return };
    let Some(off) = at.checked_sub(ar.a).filter(|&o| o < ar.len) else { return };
    let end = off.saturating_add(len).min(ar.len);
    for page in off / PAGE..end.div_ceil(PAGE) {
        ar.pages[page].store(what as u8, Relaxed);
    }
}

/// What the arena page at `at` holds, by its address in window A or B, and
/// whether it is window B's; `None` outside the arena.
#[inline]
pub(crate) fn kind(at: usize) -> Option<(Holds, bool)> {
    let ar = ARENA.get()?;
    let (off, in_b) = if let Some(o) = at.checked_sub(ar.a).filter(|&o| o < ar.len) {
        (o, false)
    } else {
        (at.checked_sub(ar.b).filter(|&o| o < ar.len)?, true)
    };
    let what = match ar.pages[off / PAGE].load(Relaxed) {
        1 => Holds::Gpu,
        2 => Holds::Cpu,
        _ => Holds::Nothing,
    };
    Some((what, in_b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_s_kind_is_found_from_either_window() {
        arena_opened(0x10_0000_0000, 0x40_0000_0000, 16 * PAGE);
        arena_holds(0x10_0000_0000 + 2 * PAGE, PAGE + 1, Holds::Cpu);
        assert_eq!(kind(0x10_0000_0000 + 2 * PAGE + 5), Some((Holds::Cpu, false)));
        assert_eq!(kind(0x40_0000_0000 + 3 * PAGE), Some((Holds::Cpu, true)));
        assert_eq!(kind(0x40_0000_0000 + 4 * PAGE), Some((Holds::Nothing, true)));
        assert_eq!(kind(0x10_0000_0000 + 16 * PAGE), None);
        arena_holds(0x10_0000_0000 + 2 * PAGE, 2 * PAGE, Holds::Nothing);
        assert_eq!(kind(0x10_0000_0000 + 3 * PAGE), Some((Holds::Nothing, false)));
    }
}
