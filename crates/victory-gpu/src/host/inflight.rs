//! What shaders wrote, brought down by the flight itself
//! (`VICTORY_FETCH_IN_FLIGHT=1`; off by default).
//!
//! With the relay a flight's compare says which pieces of the declared
//! ranges its shaders changed, and those pieces are then fetched with a
//! list of the relay's own on the card's copy queue (`relay_copy`), which
//! was to run beside whatever was sent meanwhile. Under vkd3d-proton and
//! RADV about one such fetch a frame does not: it ends when the last drawing
//! submission sent before it ends, 20 to 34 ms later in the pool of the boat
//! save at 3840x2160 (10 to 20 submissions; issue #131, timelines
//! cmp-i131-q1-none: 93 fetches in 600 ms, median 0.19 ms, 18 of them over
//! 6 ms). Every landing behind it waits with it, and so does the title: its
//! render thread stands in its own wait for a memory value a list writes
//! when it has run (`monitorx`/`mwaitx` at image `+0x4fb0bd0`), which is
//! written after the landing (20 of 36 stack dumps there and at the start of
//! the scene before it, run cmp-i131-q4-stacks). Not the cause, each tried
//! in a run: RADV's transfer queue, vkd3d-proton's clears of new memory,
//! renderer port 1's memory opened in place, freed copies kept.
//!
//! Here the flight's own compare list ends with copies, into memory of the
//! PC (a ring, [`Ring`]), of the pieces of its declared ranges that a compare
//! flagged lately ([`Recent`]): the same buffers are written frame after
//! frame (about 370 pieces a frame are compared there and 175 flagged, 2 MB;
//! every piece copied was 6 to 9 MB a frame and cost the interview, where the
//! card is the bound, 1.5 fps of 47.6, run cmp-i131-f1-flight). When the
//! flight is landed the flagged pieces are already down, as they were when
//! the flight ended, and are put where the fetch would have put them
//! ([`jobs`]); the rest of the landing is as before. A landing whose pieces
//! are not all there (a piece flagged for the first time in a while, a plan
//! over [`PLAN_BYTES`], the ring gone round, a piece cut otherwise by a later
//! flight of the same landing) fetches all of them as before.
//!
//! A piece that several flights of one landing flagged comes from the last
//! of them: a fetch brought the copy as it is now, at least as new as that.

use std::sync::atomic::{AtomicU64, Ordering};

/// The ring: what the flights in the air bring down has to fit.
pub(super) const BYTES: u64 = 64 << 20;
/// The most one flight brings down itself; behind that its pieces are
/// fetched as before.
pub(super) const PLAN_BYTES: u64 = 8 << 20;

/// What `VICTORY_FETCH_IN_FLIGHT` says: 0 (unset or anything else), 1 or 2.
fn asked() -> u8 {
    static ASKED: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *ASKED.get_or_init(|| match std::env::var("VICTORY_FETCH_IN_FLIGHT").as_deref() {
        Ok("1") => 1,
        Ok("2") => 2,
        _ => 0,
    })
}

/// `VICTORY_FETCH_IN_FLIGHT=1` or `=2` (A/B-able by that name in a
/// diagnostics build).
pub(super) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_FETCH_IN_FLIGHT") {
        return on;
    }
    asked() > 0
}

/// `VICTORY_FETCH_IN_FLIGHT=2`: every piece of the declared ranges comes
/// down, lately flagged or not.
pub(super) fn all() -> bool {
    asked() == 2
}

/// Since the last frame-rate line: bytes the flights copied down themselves,
/// landings that took all their pieces from them, landings that fetched as
/// before though the switch is on, pieces taken.
pub(super) static STATS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(super) fn count(which: usize, n: u64) {
    STATS[which].fetch_add(n, Ordering::Relaxed);
}

/// For the log, over `frames` frames.
pub(super) fn log(frames: f64) {
    let t: Vec<f64> = STATS.iter().map(|s| s.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    if t.iter().all(|&v| v == 0.0) {
        return;
    }
    tracing::info!(
        "what shaders wrote brought down by the flights themselves per frame (VICTORY_FETCH_IN_FLIGHT=1): {:.2} MB copied by them; \
         {:.2} landings took their {:.0} pieces from it with no fetch, {:.2} fetched over the copy queue as before",
        t[0] / (1 << 20) as f64,
        t[1],
        t[3],
        t[2],
    );
}

/// The landings a flagged piece is brought down by the flights for, after
/// the last time a compare flagged it (about 16 landings a frame).
const KEPT: u64 = 512;

/// Which pieces the compares flagged lately: (copy, piece) and the landing
/// that last flagged it.
#[derive(Default)]
pub(super) struct Recent {
    landing: u64,
    last: std::collections::HashMap<(u64, u32), u64>,
}

impl Recent {
    /// A landing begins.
    pub(super) fn next(&mut self) {
        self.landing += 1;
        // (Copies come and go: those not flagged for long are let go.)
        if self.last.len() > 1 << 16 {
            let now = self.landing;
            self.last.retain(|_, at| now - *at <= KEPT);
        }
    }

    /// A compare flagged `piece` of `copy`.
    pub(super) fn flagged(&mut self, copy: u64, piece: u32) {
        self.last.insert((copy, piece), self.landing);
    }

    /// Whether a flight brings `piece` of `copy` down itself.
    pub(super) fn likely(&self, copy: u64, piece: u32) -> bool {
        self.last.get(&(copy, piece)).is_some_and(|at| self.landing - at <= KEPT)
    }
}

/// [`Recent`], for the thread that lands (which tells) and the one that
/// submits (which asks).
pub(super) fn recent() -> std::sync::MutexGuard<'static, Recent> {
    static RECENT: std::sync::OnceLock<std::sync::Mutex<Recent>> = std::sync::OnceLock::new();
    RECENT.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Places in memory of `size` bytes given out one behind the other, from
/// the start again when the end is reached: a place is good until `size`
/// bytes were given out behind its start.
#[derive(Clone, Copy)]
pub(super) struct Ring {
    size: u64,
    /// Bytes given out so far, the skipped ends counted.
    head: u64,
}

impl Ring {
    pub(super) fn new(size: u64) -> Ring {
        Ring { size, head: 0 }
    }

    /// A place of `len` bytes in one stretch: its number, for [`Ring::holds`]
    /// and [`Ring::offset`]. `None`: longer than the ring.
    pub(super) fn take(&mut self, len: u64) -> Option<u64> {
        if len == 0 || len > self.size {
            return None;
        }
        let at = self.head % self.size;
        if at + len > self.size {
            self.head += self.size - at;
        }
        let place = self.head;
        self.head += len;
        Some(place)
    }

    /// Where place `place` lies in the memory.
    pub(super) fn offset(&self, place: u64) -> u64 {
        place % self.size
    }

    /// Whether nothing given out since lies over a place that starts at
    /// `place` (whatever its length: a later place ends at most `size`
    /// behind its own start).
    pub(super) fn holds(&self, place: u64) -> bool {
        self.head <= place + self.size
    }
}

/// A piece of a copy: the copy, its offsets in it, and a place (in the ring
/// for a piece a flight brought down, in the fetch's memory for one to land).
pub(super) type Piece = (usize, usize, usize, u64);

/// Where piece (`copy`, `lo`, `hi`) is in what a flight brought down
/// (`flown`, sorted).
pub(super) fn find(flown: &[Piece], copy: usize, lo: usize, hi: usize) -> Option<u64> {
    let i = flown.binary_search_by(|p| (p.0, p.1, p.2).cmp(&(copy, lo, hi))).ok()?;
    Some(flown[i].3)
}

/// The copies that fill the pieces to land (`landed`, each with its place in
/// the fetch's memory) out of what the flights brought down (`flown`, in the
/// order of their flights, each with its place in the ring): (from, to,
/// bytes), a later one over an earlier one where they overlap. `None` if a
/// byte of a piece to land is in none of them.
pub(super) fn jobs(landed: &[Piece], flown: &[Piece]) -> Option<Vec<(u64, u64, usize)>> {
    let mut out = Vec::with_capacity(landed.len());
    for &(copy, lo, hi, to) in landed {
        let mut covered: Vec<(usize, usize)> = Vec::new();
        for &(c, a, b, from) in flown {
            let (from_lo, to_hi) = (a.max(lo), b.min(hi));
            if c != copy || from_lo >= to_hi {
                continue;
            }
            out.push((from + (from_lo - a) as u64, to + (from_lo - lo) as u64, to_hi - from_lo));
            covered.push((from_lo, to_hi));
        }
        covered.sort_unstable();
        let mut reached = lo;
        for (a, b) in covered {
            if a > reached {
                return None;
            }
            reached = reached.max(b);
        }
        if reached < hi {
            return None;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{KEPT, Recent, Ring, find, jobs};

    #[test]
    fn a_place_is_one_stretch_and_good_until_the_ring_came_round() {
        let mut ring = Ring::new(100);
        let a = ring.take(60).unwrap();
        assert_eq!((ring.offset(a), ring.holds(a)), (0, true));
        // 60 more do not fit behind it: from the start again, over `a`.
        let b = ring.take(60).unwrap();
        assert_eq!(ring.offset(b), 0);
        assert!(!ring.holds(a));
        assert!(ring.holds(b));
        // Behind `b`, not over it.
        let c = ring.take(40).unwrap();
        assert_eq!(ring.offset(c), 60);
        assert!(ring.holds(b) && ring.holds(c));
        // Over `b`'s start: `b` is gone, `c` is not.
        let d = ring.take(10).unwrap();
        assert_eq!(ring.offset(d), 0);
        assert!(!ring.holds(b));
        assert!(ring.holds(c));
        assert_eq!(ring.take(101), None);
        assert_eq!(ring.take(0), None);
    }

    #[test]
    fn a_piece_is_brought_down_for_a_while_after_a_compare_flagged_it() {
        let mut recent = Recent::default();
        recent.next();
        assert!(!recent.likely(7, 3));
        recent.flagged(7, 3);
        assert!(recent.likely(7, 3));
        assert!(!recent.likely(7, 4) && !recent.likely(8, 3));
        for _ in 0..KEPT {
            recent.next();
        }
        assert!(recent.likely(7, 3));
        recent.next();
        assert!(!recent.likely(7, 3));
    }

    #[test]
    fn a_piece_is_found_by_its_copy_and_offsets() {
        let flown = [(1, 0, 16, 100), (1, 16, 32, 116), (2, 0, 16, 200)];
        assert_eq!(find(&flown, 1, 16, 32), Some(116));
        assert_eq!(find(&flown, 2, 0, 16), Some(200));
        assert_eq!(find(&flown, 2, 0, 8), None);
    }

    #[test]
    fn pieces_joined_for_the_landing_are_filled_from_each_flown_piece() {
        // Two pieces of copy 1 that touch were joined into one to land at
        // 1000; copy 2's piece lands at 1048.
        let flown = [(1, 0, 16, 500), (1, 16, 48, 700), (2, 8, 24, 900)];
        let landed = [(1, 0, 48, 1000), (2, 8, 24, 1048)];
        assert_eq!(jobs(&landed, &flown), Some(vec![(500, 1000, 16), (700, 1016, 32), (900, 1048, 16)]));
        // A piece to land that is only a part of a flown one.
        assert_eq!(jobs(&[(1, 20, 40, 0)], &flown), Some(vec![(704, 0, 20)]));
        // A byte nobody brought down: fetched as before.
        assert_eq!(jobs(&[(1, 0, 64, 0)], &flown), None);
        assert_eq!(jobs(&[(3, 0, 8, 0)], &flown), None);
    }

    #[test]
    fn where_two_flights_brought_the_same_bytes_the_later_one_is_put_last() {
        let flown = [(1, 0, 32, 100), (1, 16, 32, 300)];
        assert_eq!(jobs(&[(1, 0, 32, 0)], &flown), Some(vec![(100, 0, 32), (300, 16, 16)]));
    }
}
