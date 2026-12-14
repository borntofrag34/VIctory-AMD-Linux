//! The totals of draws, dispatches and drops run on the host, counted per
//! host list and added into the totals when the list closes
//! (`VICTORY_DRAW_COUNTS_PER_LIST`, on; `=0`: every draw bumps the totals, as
//! before). From larp PR #6453 (larpcity/larp `0761c8d9`).
//!
//! Why: the totals bumped with a locked add on every draw, dispatch and drop
//! are one cache line that every recording thread pulls back and forth (with
//! `VICTORY_THIN=1`, the eight `victory-list-N` threads). A list's own counts
//! sit on a line of their own that only its recording thread writes.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Draws, dispatches and drops: the totals of the process ([`TOTALS`]), or a
/// list's own counts ([`ListDrawCounts`]).
#[derive(Default)]
pub(crate) struct Totals {
    /// Draws (and mesh dispatches) run on the host so far.
    pub(crate) drawn: AtomicU64,
    /// Dispatches run on the host so far.
    pub(crate) dispatched: AtomicU64,
    /// Draws, mesh dispatches and dispatches recorded but not run on the
    /// host (no host pipeline) since the last `crate::draw::take_dropped`.
    pub(crate) dropped: AtomicU64,
}

impl Totals {
    const fn new() -> Self {
        Self {
            drawn: AtomicU64::new(0),
            dispatched: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
        }
    }

    fn each(&self) -> [&AtomicU64; 3] {
        [&self.drawn, &self.dispatched, &self.dropped]
    }
}

/// The totals the readers see (`crate::draw::drawn`, `dispatched`,
/// `take_dropped`, `dropped_now`).
pub(crate) static TOTALS: Totals = Totals::new();

/// Whether a list counts its draws itself and adds them into the totals at
/// its close (`VICTORY_DRAW_COUNTS_PER_LIST`, on unless `0`). Read once; each
/// list keeps the answer it was made with, so no draw reads it.
pub(crate) fn per_list() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("VICTORY_DRAW_COUNTS_PER_LIST").is_none_or(|v| v != "0")
    })
}

/// One list's draws, dispatches and drops since its last close, added into
/// the totals ([`TOTALS`]) when it closes, when it is reset and when it is
/// dropped.
///
/// A D3D12 list is not free-threaded: one thread records it at a time, and
/// whatever hands it to another thread orders the two. So a bump is a load
/// and a store, not a locked add: no two bumps of one list overlap.
///
/// What a reader of the totals sees: a list's counts at its first reading
/// after the list's close, none before. A list is closed before it is
/// submitted, so a reader at a present sees every list closed for that frame;
/// a list still being translated then (`VICTORY_THIN=1`) is counted one
/// reading later, all of it rather than the draws translated so far. No count
/// is lost or counted twice: sums over readings are exact.
#[repr(align(64))]
pub(crate) struct ListDrawCounts {
    mine: Totals,
    /// Where the counts go: [`TOTALS`] (another place in tests).
    totals: &'static Totals,
    /// [`per_list`] when the list was made; otherwise every bump goes to the
    /// totals at once, as before.
    per_list: bool,
}

impl ListDrawCounts {
    pub(crate) fn new() -> Self {
        Self::with(per_list(), &TOTALS)
    }

    const fn with(per_list: bool, totals: &'static Totals) -> Self {
        Self {
            mine: Totals::new(),
            totals,
            per_list,
        }
    }

    /// Bumps a counter only the list's recording thread writes, or the
    /// shared total.
    #[inline]
    fn bump(&self, mine: &AtomicU64, total: &AtomicU64) {
        if self.per_list {
            mine.store(mine.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
        } else {
            total.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// A draw (or mesh dispatch) run on the host.
    #[inline]
    pub(crate) fn drew(&self) {
        self.bump(&self.mine.drawn, &self.totals.drawn);
    }

    /// A dispatch run on the host.
    #[inline]
    pub(crate) fn dispatched(&self) {
        self.bump(&self.mine.dispatched, &self.totals.dispatched);
    }

    /// A draw, mesh dispatch or dispatch recorded but not run on the host.
    #[inline]
    pub(crate) fn dropped(&self) {
        self.bump(&self.mine.dropped, &self.totals.dropped);
    }

    /// Adds the counts into the totals and zeroes them: at the list's close,
    /// on the thread that closes it, at its reset and when it is dropped.
    pub(crate) fn flush(&self) {
        for (mine, total) in self.mine.each().into_iter().zip(self.totals.each()) {
            // Nothing to take (switched off, or at a reset after the close):
            // no write.
            if mine.load(Ordering::Relaxed) == 0 {
                continue;
            }
            let n = mine.swap(0, Ordering::Relaxed);
            if n != 0 {
                total.fetch_add(n, Ordering::Relaxed);
            }
        }
    }
}

impl Drop for ListDrawCounts {
    /// A list dropped with counts not yet added (never closed since its last
    /// draws) still has them in the totals.
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::{ListDrawCounts, Totals};

    /// Totals of a test's own (other tests may draw into the process's).
    fn totals() -> &'static Totals {
        Box::leak(Box::default())
    }

    fn read(t: &Totals) -> [u64; 3] {
        t.each().map(|c| c.load(Ordering::Relaxed))
    }

    fn record(list: &ListDrawCounts, drawn: u64, dispatched: u64, dropped: u64) {
        (0..drawn).for_each(|_| list.drew());
        (0..dispatched).for_each(|_| list.dispatched());
        (0..dropped).for_each(|_| list.dropped());
    }

    #[test]
    fn list_counts_are_on_a_line_of_their_own() {
        assert_eq!(std::mem::align_of::<ListDrawCounts>(), 64);
        assert_eq!(std::mem::size_of::<ListDrawCounts>(), 64);
    }

    #[test]
    fn list_draws_reach_the_totals_at_close() {
        let t = totals();
        let list = ListDrawCounts::with(true, t);
        record(&list, 5, 3, 2);
        // Nothing reaches the totals before the close.
        assert_eq!(read(t), [0, 0, 0]);
        list.flush();
        assert_eq!(read(t), [5, 3, 2], "drawn, dispatched, dropped after the close");
        // A second close (or the reset after it) adds nothing; a reused list
        // adds only what it recorded since.
        list.flush();
        assert_eq!(read(t), [5, 3, 2], "a close with no new draws adds nothing");
        list.drew();
        list.flush();
        assert_eq!(read(t), [6, 3, 2], "only the draws since the last close are added");
    }

    #[test]
    fn a_list_dropped_without_a_close_still_counts() {
        let t = totals();
        {
            let list = ListDrawCounts::with(true, t);
            record(&list, 4, 2, 1);
            assert_eq!(read(t), [0, 0, 0], "nothing before the close or the drop");
        }
        assert_eq!(read(t), [4, 2, 1]);
    }

    #[test]
    fn switched_off_every_draw_bumps_the_totals_at_once() {
        let t = totals();
        let list = ListDrawCounts::with(false, t);
        record(&list, 3, 2, 1);
        assert_eq!(read(t), [3, 2, 1], "counted at the draw, as before");
        list.flush();
        drop(list);
        assert_eq!(read(t), [3, 2, 1], "a close or a drop adds nothing more");
    }

    #[test]
    fn lists_closed_on_many_threads_sum_to_every_draw() {
        const THREADS: u64 = 8;
        const DRAWS: u64 = 10_000;
        let t = totals();
        std::thread::scope(|s| {
            for _ in 0..THREADS {
                s.spawn(|| {
                    let list = ListDrawCounts::with(true, t);
                    for i in 0..DRAWS {
                        list.drew();
                        if i % 10 == 0 {
                            list.dropped();
                        }
                    }
                    list.flush();
                });
            }
        });
        assert_eq!(read(t), [THREADS * DRAWS, 0, THREADS * DRAWS / 10]);
    }
}
