//! Diagnostics (issue #138): the host copies' refreshes, the write watch's
//! askings, the guards' protection changes and write faults, and the
//! textures' refreshes, by the reservation of the title's they fall in.
//!
//! The title makes a handful of reservations with `XMemVirtualAlloc` and
//! keeps them for the run; each is told here with the arguments the title
//! passed ([`title_reservation`]) and named where those arguments are known
//! (the names and the arguments that tell them are gamingwithhomie/larp's,
//! `crates/larp-gpu/src/regions.rs`, read for this same executable). The
//! frame lines then say, per reservation, what a hook on the title's own
//! statements about that memory could take away at most.
//!
//! Diagnostics builds count with `VICTORY_BY_RESERVATION=1` (off by
//! default: nothing is counted and no line is written; the count of the
//! streamed chunks, `crate::streamed`, turns it on too). Nothing here changes
//! what is copied or asked; release builds keep only the table of
//! reservations.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

/// Reservations kept; slot 0 is title memory in none of them.
const SLOTS: usize = 24;

/// `[start, end)` of each reservation told, from slot 1 on; 0: none.
static AT: [[AtomicUsize; 2]; SLOTS] = [const { [const { AtomicUsize::new(0) }; 2] }; SLOTS];
/// The title's XMem flags and protection of each.
static ASKED: [[AtomicU64; 2]; SLOTS] = [const { [const { AtomicU64::new(0) }; 2] }; SLOTS];
static USED: AtomicU32 = AtomicU32::new(1);

/// The title reserved `[at, at + len)` at an address of the runtime's
/// choice, with these arguments of `XMemVirtualAlloc` as it passed them.
pub fn title_reservation(at: usize, len: usize, kind: u32, flags: u64, protect: u32) {
    let slot = USED.fetch_add(1, Relaxed) as usize;
    if slot >= SLOTS {
        return;
    }
    ASKED[slot][0].store(flags, Relaxed);
    ASKED[slot][1].store(u64::from(protect) | u64::from(kind) << 32, Relaxed);
    AT[slot][1].store(at.saturating_add(len), Relaxed);
    AT[slot][0].store(at, Relaxed);
}

/// The slot of the reservation holding `at` (0: none).
#[cfg(feature = "diagnostics")]
#[inline]
fn slot(at: usize) -> usize {
    let used = (USED.load(Relaxed) as usize).min(SLOTS);
    (1..used).find(|&i| at >= AT[i][0].load(Relaxed) && at < AT[i][1].load(Relaxed)).unwrap_or(0)
}

/// What the title's arguments say a reservation is (larp's names).
#[cfg(feature = "diagnostics")]
fn name(kind: u32, flags: u64, protect: u32) -> &'static str {
    match (flags, protect) {
        (0x283, 0x2404) if kind == 0x2000_3000 => "the write-combined heap",
        (0x23, 0x2404) => "the alias pool",
        (0x23, 0x2004) => "the pager's pool view",
        (0x183, 0x22004) => "a coherent heap",
        (0x7 | 0x27, _) => "the graphics heap",
        (0x21, 0x4) => "physical pages' window A (the CPU's)",
        (0x3, 0x801) => "physical pages' window B (the GPU's)",
        (0x283, 0x2004) => "a depth target's allocation",
        (0x283, 0x42404) => "the nocache arena",
        _ => "another reservation",
    }
}

/// What is counted per reservation.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum What {
    /// Refreshes of host copies the lists name, and their bytes.
    Steps,
    StepBytes,
    /// Spans of copies brought up to date (those not known to copy
    /// nothing), their bytes, the bytes copied, and the nanoseconds (all
    /// threads).
    Spans,
    SpanBytes,
    Copied,
    SpanNs,
    /// Questions to the write watch, and those of them the guards answered.
    Questions,
    Guarded,
    /// Kernel askings, the KiB they walked, their nanoseconds and the
    /// 4 KiB pages they found written.
    Askings,
    AskedKib,
    AskingNs,
    Written,
    /// Blocks of 64 KiB whose protection the guards changed (made
    /// read-only or opened) and the nanoseconds of the changes.
    Protected,
    ProtectNs,
    /// The title's write faults on guarded blocks and their nanoseconds.
    Faults,
    FaultNs,
    /// Textures' refreshes, their nanoseconds and the bytes read.
    Textures,
    TextureNs,
    TextureBytes,
}

#[cfg(feature = "diagnostics")]
pub(crate) const WHATS: usize = 19;

#[cfg(feature = "diagnostics")]
static COUNT: [[AtomicU64; WHATS]; SLOTS] = [const { [const { AtomicU64::new(0) }; WHATS] }; SLOTS];

/// The same for the pager arena's pages (`crate::arena`), told apart from the
/// windows around them: by window (A, B) and by what the page holds.
#[cfg(feature = "diagnostics")]
static ARENA_COUNT: [[[AtomicU64; WHATS]; 3]; 2] = [const { [const { [const { AtomicU64::new(0) }; WHATS] }; 3] }; 2];

/// `VICTORY_BY_RESERVATION`: `1` counts and writes the lines (as does the
/// count of the streamed chunks, which is these counts for the physical
/// pages' two windows told apart further).
#[cfg(feature = "diagnostics")]
#[inline]
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        #[cfg(windows)]
        if crate::streamed::on() {
            return true;
        }
        std::env::var("VICTORY_BY_RESERVATION").is_ok_and(|v| v.trim() == "1")
    })
}

/// `n` more of `what`, for title memory at `at`.
#[cfg(feature = "diagnostics")]
#[inline]
pub(crate) fn count(what: What, at: usize, n: u64) {
    if !on() {
        return;
    }
    // The pager arena's pages apart, by window and by what they hold
    // (issue #148).
    match crate::arena::kind(at) {
        Some((holds, in_b)) => ARENA_COUNT[usize::from(in_b)][holds as usize][what as usize].fetch_add(n, Relaxed),
        None => COUNT[slot(at)][what as usize].fetch_add(n, Relaxed),
    };
    #[cfg(windows)]
    crate::streamed::count(what, at, n);
}

/// With the frame lines: a line per reservation that had anything, per
/// frame.
#[cfg(feature = "diagnostics")]
pub(crate) fn lines(frames: f64) {
    crate::arena::line(frames);
    if !on() {
        return;
    }
    #[cfg(windows)]
    crate::streamed::lines(frames);
    let used = (USED.load(Relaxed) as usize).min(SLOTS);
    for i in 0..used {
        let c: [f64; WHATS] = std::array::from_fn(|w| COUNT[i][w].swap(0, Relaxed) as f64 / frames.max(1.0));
        if c.iter().all(|&v| v == 0.0) {
            continue;
        }
        let (start, end) = (AT[i][0].load(Relaxed), AT[i][1].load(Relaxed));
        let (flags, word) = (ASKED[i][0].load(Relaxed), ASKED[i][1].load(Relaxed));
        let what = if i == 0 {
            "title memory in no reservation".to_owned()
        } else {
            format!(
                "{} ({start:#x}+{} MB, flags {flags:#x}, protection {:#x})",
                name((word >> 32) as u32, flags, word as u32),
                (end - start) >> 20,
                word as u32
            )
        };
        line(&what, &c);
    }
    for (window, by) in ARENA_COUNT.iter().enumerate() {
        for (holds, counts) in by.iter().enumerate() {
            let c: [f64; WHATS] = std::array::from_fn(|w| counts[w].swap(0, Relaxed) as f64 / frames.max(1.0));
            if c.iter().all(|&v| v == 0.0) {
                continue;
            }
            let what = format!(
                "the pager arena in window {}, {} (0x0+0 MB, flags 0x0, protection 0x0)",
                ["A", "B"][window],
                ["pages holding nothing", "GPU chunks' pages", "CPU chunks' pages"][holds]
            );
            line(&what, &c);
        }
    }
}

/// One reservation's line, of the counts `c` a frame.
#[cfg(feature = "diagnostics")]
fn line(what: &str, c: &[f64; WHATS]) {
    let of = |w: What| c[w as usize];
    tracing::info!(
        "by reservation per frame (issue #138), {what}: refreshes named {:.0} ({:.0} MB); spans brought up to date {:.0} \
         ({:.1} MB looked at, {:.2} MB copied, {:.2} ms on all threads); questions to the write watch {:.0}, {:.0} of them \
         the guards'; kernel askings {:.0} ({:.0} MB walked, {:.2} ms, {:.0} pages of 4 KiB written); guards: {:.0} blocks' \
         protection changed {:.2} ms, {:.0} write faults {:.2} ms; textures: {:.0} refreshes {:.2} ms, {:.1} MB read",
        of(What::Steps),
        of(What::StepBytes) / 1e6,
        of(What::Spans),
        of(What::SpanBytes) / 1e6,
        of(What::Copied) / 1e6,
        of(What::SpanNs) / 1e6,
        of(What::Questions),
        of(What::Guarded),
        of(What::Askings),
        of(What::AskedKib) / 1024.0,
        of(What::AskingNs) / 1e6,
        of(What::Written),
        of(What::Protected),
        of(What::ProtectNs) / 1e6,
        of(What::Faults),
        of(What::FaultNs) / 1e6,
        of(What::Textures),
        of(What::TextureNs) / 1e6,
        of(What::TextureBytes) / 1e6,
    );
}

#[cfg(all(test, feature = "diagnostics"))]
mod tests {
    use super::*;

    #[test]
    fn the_title_s_reservations_are_named_by_their_arguments() {
        assert_eq!(name(0x2000_3000, 0x283, 0x2404), "the write-combined heap");
        assert_eq!(name(0x2040_2000, 0x23, 0x2404), "the alias pool");
        assert_eq!(name(0x2000_3000, 0x183, 0x22004), "a coherent heap");
        assert_eq!(name(0x2000_3000, 0x283, 0x42404), "the nocache arena");
        assert_eq!(name(0x2000, 0x7, 0x1), "the graphics heap");
    }
}
