//! The pager arena's pages by what they hold (issue #148).
//!
//! `victory_hle`'s `pager_arena` serves the title's resource maps from one
//! block of window A, its pages mapped there and at the same place in window
//! B once for good. Every 64 KiB page of it holds a GPU (physical) chunk, a
//! CPU (virtual) chunk, or nothing: the allocator never puts the two kinds in
//! one page. It says so here at each hand-out and release ([`arena_holds`]),
//! so that the GPU side can tell, by address in either window, what a page
//! of the arena is ([`kind`]).
//!
//! What it is for ([`gpu_only`]): the arena's pages are views at A and at B,
//! so a refresh of a copy over B guarded every page its range took in, with
//! their views at A, which the title writes all the time. A copy's range is
//! the hull of what the lists named in it (`host::Batch::add`), and between
//! GPU chunks it takes in CPU chunks' pages nothing named: at the pool of the
//! boat save (run pcb1-cnt) 257 protection changes and 115 write faults a
//! frame fell on CPU chunks' pages at A, 9.2 ms of all threads' time, a fifth
//! of all the write detection.
//!
//! Safe by construction, not by what the title is thought to do: a page left
//! alone is one that holds no GPU chunk **and** that nothing read for the card
//! named since it was last handed out or given back ([`named`]: a refresh a
//! list named, a texture refreshed, a page taken for the card's memory). A
//! page named while it was left alone goes back under the guards at once and
//! stays there until its next hand-out or release: not clean, the next asking
//! tells it written, the copy takes it again and guards it.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed, Ordering::SeqCst};

/// The arena's page.
const PAGE: usize = 64 << 10;

/// In a page's byte, beside what it holds: something read for the card
/// named it since it was last handed out or given back.
const NAMED: u8 = 0x80;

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

/// Whether the guards leave alone the arena's pages that hold no GPU chunk
/// and that nothing read for the card named ([`unread`];
/// `VICTORY_ARENA_GPU_ONLY`, on; `=0`: guarded as any other page, as before;
/// A/B-able by that name): never made read-only,
/// never told as written, so never copied again. A copy whose range takes
/// one in keeps what it read there, which no list named. A page that comes
/// to hold a GPU chunk is told mapped anew at its hand-out (`victory_hle`'s
/// `pager_arena` `tell`), which takes what copies kept there with it.
pub(crate) fn gpu_only() -> bool {
    level() >= 1
}

/// Whether, with [`gpu_only`], the guards also leave alone the arena's pages
/// that hold a GPU chunk which nothing read for the card named since its
/// hand-out (`VICTORY_ARENA_NAMED_ONLY=1`, off; A/B-able by that name). The
/// construction is the same: every reader names its range before it asks
/// (a refresh a list named, the heap pass's views, a texture, a page taken
/// for the card), and a page named goes back under the guards until its next
/// hand-out or release. What it leaves out: the span copies' pages between
/// the views and ranges the readers named, and the title's writes into
/// chunks handed out before anything reads them.
pub(crate) fn named_only() -> bool {
    level() >= 2
}

/// How much the guards leave alone: 0 nothing, 1 [`gpu_only`], 2 also
/// [`named_only`].
#[inline]
fn level() -> u8 {
    // (Nothing in unit tests unless one asks for it on its thread.)
    #[cfg(test)]
    {
        LEVEL_IN_TEST.get()
    }
    #[cfg(not(test))]
    {
        let level = if crate::toggled!("VICTORY_ARENA_GPU_ONLY") {
            1 + u8::from(crate::titlewrite::asked_for!("VICTORY_ARENA_NAMED_ONLY"))
        } else {
            0
        };
        #[cfg(feature = "diagnostics")]
        seen(level);
        level
    }
}

/// While `VICTORY_AB` turns [`gpu_only`] or [`named_only`] (diagnostics
/// builds): the [`level`] last seen, or [`CLEARING`] while a thread that saw
/// it lower clears what the higher one left behind.
#[cfg(feature = "diagnostics")]
static SEEN: AtomicU8 = AtomicU8::new(0);

#[cfg(feature = "diagnostics")]
const CLEARING: u8 = 3;

/// [`level`] was seen at `level`. The pages left alone at a higher level were
/// published without a guard (`watch`'s `publish_unread`), and at a lower
/// one nothing names them as it did ([`named`]): so the first thread to see
/// it lower takes every arena page's bits away, in both windows, before it
/// goes on, and the others wait for that. Every reader names its range
/// before it asks, so no asking at the lower level finds a page still known
/// by its bits (a publisher looks again after setting a bit). Seen higher,
/// nothing is to be done: a page that is left alone from now on was read
/// under the guards, and the next reader names it before it asks.
#[cfg(feature = "diagnostics")]
#[inline]
fn seen(level: u8) {
    let was = SEEN.load(Relaxed);
    if level > was && was != CLEARING {
        let _ = SEEN.compare_exchange(was, level, SeqCst, Relaxed);
    } else if level < was {
        lowered(level);
    }
}

#[cfg(feature = "diagnostics")]
#[cold]
fn lowered(level: u8) {
    let was = SEEN.load(SeqCst);
    if was != CLEARING && was > level && SEEN.compare_exchange(was, CLEARING, SeqCst, Relaxed).is_ok() {
        if let Some(ar) = ARENA.get() {
            crate::watch::arena_asked_again(ar.a, ar.b, ar.len);
        }
        SEEN.store(level, SeqCst);
    } else {
        while SEEN.load(SeqCst) == CLEARING {
            std::thread::yield_now();
        }
    }
}

#[cfg(test)]
thread_local! {
    /// [`level`], for what this thread does.
    static LEVEL_IN_TEST: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Whether the 64 KiB block at `at` is an arena page the guards may leave
/// alone: it holds a CPU chunk or nothing (in either window), or with
/// [`named_only`] a GPU chunk too, and nothing read for the card named it
/// since its last hand-out or release.
#[inline]
pub(crate) fn unread(at: usize) -> bool {
    let Some((ar, page, _)) = page_of(at) else { return false };
    // (In this order with [`named`]: a publisher that sets a page's bit
    // looks here after, a namer clears the bit after naming the page.)
    let v = ar.pages[page].load(SeqCst);
    v & NAMED == 0 && (v & !NAMED != Holds::Gpu as u8 || named_only())
}

/// What reads title memory for the card, for [`named`]'s counts.
#[derive(Clone, Copy, Debug)]
#[repr(usize)]
pub(crate) enum Reader {
    /// A refresh a list named (`Shadow::refresh`, `HostList::defer_refresh`).
    Refresh = 0,
    /// A refresh found beside the recording (`HostList::take_coming`): the
    /// heap pass's span over a copy's views, named without [`gpu_only`]
    /// only (with it the pass names each view, [`Reader::HeapView`]).
    Coming = 1,
    /// A texture's refresh (`texture::Staging::refresh`).
    Texture = 2,
    /// A page taken for the card's memory (`memory`).
    CardPage = 3,
    /// A buffer view of the heap shaders pick by index, its own range
    /// (`draw::heap_buffer_pass` with [`gpu_only`]; without, the pass's span
    /// over a copy's views is named, as [`Reader::Coming`]). One that
    /// touches a page holding no GPU chunk is a view of memory no live GPU
    /// chunk holds: of a released resource, kept in its slot.
    HeapView = 4,
}

#[cfg(feature = "diagnostics")]
const READERS: usize = 5;

/// `[at, at + len)` is read for the card by `who`: the arena pages it touches
/// that hold no GPU chunk are named, and from now on guarded as any other
/// page until their next hand-out or release ([`unread`]). Named only while
/// [`gpu_only`] is on (with it off nothing reads the names, and a phase of a
/// `VICTORY_AB` run with it off leaves none behind); counted either way
/// (diagnostics): the ranges that touched such pages, their bytes, the pages
/// named anew, and the first case of each reader said once with its stack.
#[inline]
pub(crate) fn named(at: usize, len: usize, who: Reader) {
    let Some(ar) = ARENA.get() else { return };
    if len == 0 {
        return;
    }
    let level = level();
    let (mark, gpu_too) = (level >= 1, level >= 2);
    if !mark && !cfg!(feature = "diagnostics") {
        return;
    }
    // Either window: the range lies in one of them.
    let base = if at >= ar.a && at < ar.a + ar.len {
        ar.a
    } else if at >= ar.b && at < ar.b + ar.len {
        ar.b
    } else {
        return;
    };
    let off = at - base;
    let end = off.saturating_add(len).min(ar.len);
    let mut touched = false;
    let mut anew = 0u64;
    #[cfg(feature = "diagnostics")]
    let mut gpu_anew = 0u64;
    #[cfg(feature = "diagnostics")]
    let by = crate::streamed::on();
    for page in off / PAGE..end.div_ceil(PAGE) {
        let slot = &ar.pages[page];
        let v = slot.load(Relaxed);
        #[cfg(feature = "diagnostics")]
        if by {
            ar.read_by[page].fetch_or(1 << who as u8, Relaxed);
        }
        if v & !NAMED == Holds::Gpu as u8 {
            // With [`named_only`] a GPU chunk's page is named too (and not
            // counted below, which is for the pages no GPU chunk holds).
            if gpu_too && v & NAMED == 0 && slot.fetch_or(NAMED, SeqCst) & NAMED == 0 {
                #[cfg(feature = "diagnostics")]
                {
                    gpu_anew += 1;
                }
                crate::watch::arena_page_asked_again(ar.a + page * PAGE, ar.b + page * PAGE);
            }
            continue;
        }
        touched = true;
        if mark && v & NAMED == 0 && slot.fetch_or(NAMED, SeqCst) & NAMED == 0 {
            anew += 1;
            // Known by its bits while it was left alone (`watch`'s
            // `publish_range`): not any more, in either window, so the next
            // asking goes to the guards, which tell it written.
            crate::watch::arena_page_asked_again(ar.a + page * PAGE, ar.b + page * PAGE);
        }
    }
    #[cfg(feature = "diagnostics")]
    if gpu_anew != 0 {
        GPU_NAMED_ANEW[who as usize].fetch_add(gpu_anew, Relaxed);
    }
    #[cfg(feature = "diagnostics")]
    if touched {
        let c = &NAMED_COUNT[who as usize];
        c[0].fetch_add(1, Relaxed);
        c[1].fetch_add(len as u64, Relaxed);
        c[2].fetch_add(anew, Relaxed);
        if !SAID[who as usize].swap(true, Relaxed) {
            let v = ar.pages[off / PAGE].load(Relaxed);
            tracing::warn!(
                reader = ?who,
                at = format_args!("{at:#x}"),
                len,
                window = if base == ar.a { "A" } else { "B" },
                first_page_holds = v & !NAMED,
                gpu_only = gpu_only(),
                "pager arena (issue #148): read for the card in a page that holds no GPU chunk; named, guarded from \
                 now on (said once per reader); called from:\n{}",
                std::backtrace::Backtrace::force_capture()
            );
        }
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = (touched, anew, who);
}

/// Diagnostics, since the last line: for each [`Reader`], the ranges read
/// for the card that touched arena pages holding no GPU chunk, their bytes,
/// and the pages they named anew.
#[cfg(feature = "diagnostics")]
static NAMED_COUNT: [[std::sync::atomic::AtomicU64; 3]; READERS] =
    [const { [const { std::sync::atomic::AtomicU64::new(0) }; 3] }; READERS];

/// Diagnostics, since the last line: for each [`Reader`], the pages holding
/// a GPU chunk it named anew ([`named_only`]).
#[cfg(feature = "diagnostics")]
static GPU_NAMED_ANEW: [std::sync::atomic::AtomicU64; READERS] = [const { std::sync::atomic::AtomicU64::new(0) }; READERS];

/// The first case of each reader was said.
#[cfg(feature = "diagnostics")]
static SAID: [std::sync::atomic::AtomicBool; READERS] = [const { std::sync::atomic::AtomicBool::new(false) }; READERS];

/// Diagnostics: `n` more blocks left as they were by [`gpu_only`].
#[cfg(feature = "diagnostics")]
pub(crate) fn left_out(n: u64) {
    LEFT_OUT.fetch_add(n, Relaxed);
    LEFT_LINE.fetch_add(n, Relaxed);
}

/// Diagnostics, since the start: blocks the guards left as they were by
/// [`gpu_only`].
#[cfg(feature = "diagnostics")]
static LEFT_OUT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The same since the last line.
#[cfg(feature = "diagnostics")]
static LEFT_LINE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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

/// With the frame lines, per frame, while the arena is open: what was read
/// for the card in its pages that hold no GPU chunk ([`named`]), and the
/// blocks the guards left alone.
#[cfg(feature = "diagnostics")]
pub(crate) fn line(frames: f64) {
    if ARENA.get().is_none() {
        return;
    }
    let c: [[f64; 3]; READERS] =
        std::array::from_fn(|r| std::array::from_fn(|i| NAMED_COUNT[r][i].swap(0, Relaxed) as f64 / frames.max(1.0)));
    let left = LEFT_LINE.swap(0, Relaxed) as f64 / frames.max(1.0);
    let g: [f64; READERS] = std::array::from_fn(|r| GPU_NAMED_ANEW[r].swap(0, Relaxed) as f64 / frames.max(1.0));
    let part = |r: Reader| {
        let c = c[r as usize];
        format!("{:.1} ({:.2} MB, {:.1} pages named anew)", c[0], c[1] / 1e6, c[2])
    };
    tracing::info!(
        "pager arena per frame (issue #148, VICTORY_ARENA_GPU_ONLY is {}): read for the card in pages holding no GPU \
         chunk: refreshes named {}, refreshes found beside {}, textures {}, pages taken for the card {}, the heap's \
         buffer views (their own ranges) {}; blocks the guards left as they were {left:.1}; pages holding a GPU chunk \
         named anew (VICTORY_ARENA_NAMED_ONLY is {}): by refreshes named {:.1}, textures {:.1}, pages taken for the card \
         {:.1}, the heap's buffer views {:.1}",
        if gpu_only() { "on" } else { "off" },
        part(Reader::Refresh),
        part(Reader::Coming),
        part(Reader::Texture),
        part(Reader::CardPage),
        part(Reader::HeapView),
        if named_only() { "on" } else { "off" },
        g[Reader::Refresh as usize],
        g[Reader::Texture as usize],
        g[Reader::CardPage as usize],
        g[Reader::HeapView as usize],
    );
}

struct Arena {
    a: usize,
    b: usize,
    len: usize,
    pages: Box<[AtomicU8]>,
    /// Diagnostics (the count of the streamed chunks): per page, a bit per
    /// [`Reader`] that named it since its last hand-out or release, GPU
    /// chunks' pages too ([`read_by`]).
    #[cfg(feature = "diagnostics")]
    read_by: Box<[AtomicU8]>,
}

static ARENA: OnceLock<Arena> = OnceLock::new();

/// The arena is open: `len` bytes at `a` in window A and at `b` in window B,
/// nothing handed out yet.
pub fn arena_opened(a: usize, b: usize, len: usize) {
    let pages = (0..len / PAGE).map(|_| AtomicU8::new(Holds::Nothing as u8)).collect();
    let _ = ARENA.set(Arena {
        a,
        b,
        len,
        pages,
        #[cfg(feature = "diagnostics")]
        read_by: (0..len / PAGE).map(|_| AtomicU8::new(0)).collect(),
    });
}

/// The arena pages over `[at, at + len)` (window A addresses) hold `what`
/// from now on, named by nothing yet; what was known of them by their bits
/// while the guards left them alone is not any more.
pub fn arena_holds(at: usize, len: usize, what: Holds) {
    let Some(ar) = ARENA.get() else { return };
    let Some(off) = at.checked_sub(ar.a).filter(|&o| o < ar.len) else { return };
    let end = off.saturating_add(len).min(ar.len);
    for page in off / PAGE..end.div_ceil(PAGE) {
        ar.pages[page].store(what as u8, SeqCst);
        #[cfg(feature = "diagnostics")]
        ar.read_by[page].store(0, Relaxed);
        crate::watch::arena_page_asked_again(ar.a + page * PAGE, ar.b + page * PAGE);
    }
}

/// The arena, the page of `at` in it, and whether `at` is window B's.
#[inline]
fn page_of(at: usize) -> Option<(&'static Arena, usize, bool)> {
    let ar = ARENA.get()?;
    let (off, in_b) = if let Some(o) = at.checked_sub(ar.a).filter(|&o| o < ar.len) {
        (o, false)
    } else {
        (at.checked_sub(ar.b).filter(|&o| o < ar.len)?, true)
    };
    Some((ar, off / PAGE, in_b))
}

/// What the arena page at `at` holds, by its address in window A or B, and
/// whether it is window B's; `None` outside the arena.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
#[inline]
pub(crate) fn kind(at: usize) -> Option<(Holds, bool)> {
    let (ar, page, in_b) = page_of(at)?;
    let what = match ar.pages[page].load(Relaxed) & !NAMED {
        1 => Holds::Gpu,
        2 => Holds::Cpu,
        _ => Holds::Nothing,
    };
    Some((what, in_b))
}

/// Diagnostics: for the arena page of `at` (either window), the readers
/// that named it since its last hand-out or release (a bit per [`Reader`],
/// counted with `VICTORY_STREAMED_COUNT` only), what it holds, and whether
/// `at` is window B's; `None` outside the arena.
#[cfg(feature = "diagnostics")]
#[inline]
pub(crate) fn read_by(at: usize) -> Option<(u8, Holds, bool)> {
    let (ar, page, in_b) = page_of(at)?;
    let what = match ar.pages[page].load(Relaxed) & !NAMED {
        1 => Holds::Gpu,
        2 => Holds::Cpu,
        _ => Holds::Nothing,
    };
    Some((ar.read_by[page].load(Relaxed), what, in_b))
}

/// The names of the [`Reader`]s, by their bit.
#[cfg(feature = "diagnostics")]
pub(crate) const READER_NAMES: [&str; READERS] =
    ["list refreshes", "spans found beside", "textures", "pages taken for the card", "the heap's buffer views"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_s_kind_is_found_from_either_window_and_a_named_page_is_guarded() {
        arena_opened(0x10_0000_0000, 0x40_0000_0000, 16 * PAGE);
        arena_holds(0x10_0000_0000 + 2 * PAGE, PAGE + 1, Holds::Cpu);
        arena_holds(0x10_0000_0000 + 5 * PAGE, PAGE, Holds::Gpu);
        assert_eq!(kind(0x10_0000_0000 + 2 * PAGE + 5), Some((Holds::Cpu, false)));
        assert_eq!(kind(0x40_0000_0000 + 3 * PAGE), Some((Holds::Cpu, true)));
        assert_eq!(kind(0x40_0000_0000 + 4 * PAGE), Some((Holds::Nothing, true)));
        assert_eq!(kind(0x10_0000_0000 + 16 * PAGE), None);
        assert!(unread(0x40_0000_0000 + 2 * PAGE));
        assert!(unread(0x40_0000_0000 + 4 * PAGE));
        assert!(!unread(0x40_0000_0000 + 5 * PAGE));
        assert!(!unread(0x10_0000_0000 + 16 * PAGE));
        // Switch off: counted, not named.
        named(0x40_0000_0000 + 2 * PAGE, 10, Reader::Refresh);
        assert!(unread(0x40_0000_0000 + 2 * PAGE));
        LEVEL_IN_TEST.set(1);
        // A range read for the card over the CPU chunk's second page, a free
        // page and the GPU chunk: those two pages are guarded from now on, in
        // both windows; the CPU chunk's first page is not.
        named(0x40_0000_0000 + 3 * PAGE + 100, 2 * PAGE + 10, Reader::Refresh);
        assert!(!unread(0x10_0000_0000 + 3 * PAGE));
        assert!(!unread(0x40_0000_0000 + 4 * PAGE));
        assert!(unread(0x40_0000_0000 + 2 * PAGE));
        assert_eq!(kind(0x40_0000_0000 + 3 * PAGE), Some((Holds::Cpu, true)));
        // Until its next hand-out or release.
        arena_holds(0x10_0000_0000 + 2 * PAGE, 2 * PAGE, Holds::Nothing);
        assert_eq!(kind(0x10_0000_0000 + 3 * PAGE), Some((Holds::Nothing, false)));
        assert!(unread(0x10_0000_0000 + 3 * PAGE));
        assert!(!unread(0x10_0000_0000 + 4 * PAGE));
        // With `VICTORY_ARENA_NAMED_ONLY` a GPU chunk's page nothing named
        // since its hand-out is left alone too, until a reader names it.
        arena_holds(0x10_0000_0000 + 7 * PAGE, PAGE, Holds::Gpu);
        assert!(!unread(0x40_0000_0000 + 7 * PAGE));
        LEVEL_IN_TEST.set(2);
        assert!(unread(0x40_0000_0000 + 7 * PAGE));
        // (Page 5 was read with the level at 1, which names no GPU chunk's
        // page: left alone too, until its next reader names it.)
        assert!(unread(0x10_0000_0000 + 5 * PAGE));
        named(0x40_0000_0000 + 7 * PAGE + 64, 64, Reader::HeapView);
        assert!(!unread(0x10_0000_0000 + 7 * PAGE));
        assert!(unread(0x10_0000_0000 + 5 * PAGE));
        named(0x10_0000_0000 + 5 * PAGE, 1, Reader::Texture);
        assert!(!unread(0x40_0000_0000 + 5 * PAGE));
        assert_eq!(kind(0x40_0000_0000 + 7 * PAGE), Some((Holds::Gpu, true)));
        arena_holds(0x10_0000_0000 + 7 * PAGE, PAGE, Holds::Gpu);
        assert!(unread(0x40_0000_0000 + 7 * PAGE));
        LEVEL_IN_TEST.set(1);
        assert!(!unread(0x40_0000_0000 + 7 * PAGE));
        LEVEL_IN_TEST.set(0);
    }
}
