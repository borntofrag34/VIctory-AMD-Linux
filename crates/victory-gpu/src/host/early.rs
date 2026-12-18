//! Refreshes of a submission's host copies begun while the rest of its lists
//! are still being translated (`VICTORY_EARLY_REFRESH=1`; off by default: none
//! before the submission is prepared, as before). Issue #148.
//!
//! With the title's lists translated by threads of ours (`crate::list::thin`)
//! the line of submissions (`crate::queue`'s `behind`) waits until every
//! list of the oldest submission is translated, and only then is it prepared:
//! the write watch asked, the copies the lists read brought up to date
//! ("refreshes ahead of writes"), the lists' steps run. After a shot cut at the
//! boat save's pool that preparation took 8 to 12 ms of each slow frame with
//! the card idle (agents hd and pf, timelines hk4-tlb and pfe1-df: 14.7 ms of
//! card idle a slow cycle, 8.3 of it on the submitting thread).
//!
//! Here, while the line waits for such a submission, the copies that its
//! lists already translated read ahead of their steps (`front_copies`, what
//! `Batch::refresh_front` takes) are refreshed on the line's own thread: the
//! one that would prepare it, and does nothing else meanwhile.
//!
//! Why that is sound: a refresh copies the pages the title wrote since they
//! were last copied, by the write watch's journal. The preparation, when it
//! comes, asks again and copies what the title wrote after this, as it does
//! for two submissions in a row that read the same copy; what was copied here
//! and not written since is found unchanged. Left out, and left to the
//! preparation as before: a copy that flights in the air may be writing
//! (`writes_pending`), a copy written by the card in an earlier list of the
//! same submission (behind that write the title's bytes are not what the
//! later list reads), lists from the first that waits for a memory value on
//! (the title may write what they read until the value is met), textures
//! (staging buffers), and the whole submission when its lists read what
//! flights may write (`late_blocked`). Only while no other submission is
//! being prepared (the submission lock is free); nothing goes to the card
//! from here, and no step of a list is run.
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::HashSet;
use std::hash::BuildHasherDefault;

/// What was refreshed early for the line's oldest submission: which one (by
/// a number of the caller's), how many of its lists, and the copies the card
/// writes in them (by address), which later lists' refreshes leave out.
#[derive(Default)]
pub(crate) struct Early {
    head: usize,
    upto: usize,
    written: HashSet<usize, BuildHasherDefault<super::AddressHash>>,
}

impl Early {
    /// The lists of submission `head` to look at now, when the first `ready`
    /// of them are translated: those not looked at yet. Another submission
    /// than last time begins again from its first list.
    pub(crate) fn next(&mut self, head: usize, ready: usize) -> std::ops::Range<usize> {
        debug_assert!(head != 0, "0 is no submission");
        if head != self.head {
            self.head = head;
            self.upto = 0;
            self.written.clear();
        }
        let from = self.upto;
        self.upto = self.upto.max(ready);
        from..self.upto
    }

    /// How many lists of submission `head` were looked at.
    pub(crate) fn seen(&self, head: usize) -> usize {
        if head == self.head { self.upto } else { 0 }
    }

    /// The copies of `lists` (each: the spans it reads ahead of its steps, by
    /// copy, and the copies the card writes in it), in order, to refresh
    /// now: one span per copy, joined over the lists. A copy written in an
    /// earlier list (this call's or an earlier one's for the same
    /// submission) is left out, and so is one `left_out` names.
    pub(crate) fn gather(
        &mut self,
        lists: &[(Vec<(usize, usize, usize)>, Vec<usize>)],
        left_out: impl Fn(usize) -> bool,
    ) -> Vec<(usize, usize, usize)> {
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        for (reads, writes) in lists {
            for &(key, from, to) in reads {
                if from >= to || self.written.contains(&key) || left_out(key) {
                    continue;
                }
                match spans.iter_mut().find(|s| s.0 == key) {
                    Some(s) => (s.1, s.2) = (s.1.min(from), s.2.max(to)),
                    None => spans.push((key, from, to)),
                }
            }
            self.written.extend(writes.iter().copied());
        }
        spans
    }
}

/// How many of the first lists of a submission can be looked at: translated
/// (`.0`), and before the first that waits for a memory value (`.1`).
pub(crate) fn ready(lists: impl Iterator<Item = (bool, bool)>) -> usize {
    lists.take_while(|&(done, cut)| done && !cut).count()
}

#[cfg(windows)]
pub(crate) use glue::meanwhile;

#[cfg(windows)]
mod glue {
    use super::super::*;
    use super::Early;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    type Recordings = std::sync::Arc<[std::sync::Arc<crate::list::thin::Recording>]>;

    /// The submission looked at, kept so that its address is not another's
    /// while it is remembered.
    struct Memo {
        early: Early,
        head: Option<std::sync::Weak<[std::sync::Arc<crate::list::thin::Recording>]>>,
    }

    static MEMO: std::sync::Mutex<Option<Memo>> = std::sync::Mutex::new(None);

    /// Since the start: looks that refreshed something, lists looked at,
    /// spans refreshed, lists left whole to the preparation (flights),
    /// looks put off (another submission being prepared).
    static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

    fn on() -> bool {
        static SAID: std::sync::Once = std::sync::Once::new();
        let on = crate::titlewrite::asked_for!("VICTORY_EARLY_REFRESH");
        SAID.call_once(|| {
            if on {
                tracing::info!(
                    "a submission's host copies are refreshed while its last lists are translated (VICTORY_EARLY_REFRESH=1)"
                );
            } else {
                tracing::info!(
                    "a submission's host copies are refreshed once all its lists are translated (VICTORY_EARLY_REFRESH=1: while its last lists are translated)"
                );
            }
        });
        on
    }

    /// The line's oldest submission `head` waits for its lists to be
    /// translated: what can be refreshed of those that are.
    pub(crate) fn meanwhile(head: &Recordings) {
        if !on() {
            return;
        }
        let Some(host) = host() else {
            return;
        };
        let at = std::sync::Arc::as_ptr(head) as *const () as usize;
        // (Each recording asked once: one translated between two askings
        // would count as translated without its list.)
        let lists: Vec<Option<crate::object::This>> = head.iter().map(|r| r.done().then(|| r.back())).collect();
        let ready = super::ready(lists.iter().map(|back| (back.is_some(), back.is_some_and(crate::list::cut_list))));
        let mut memo = MEMO.lock().unwrap_or_else(|e| e.into_inner());
        let memo = memo.get_or_insert_with(|| Memo { early: Early::default(), head: None });
        // (A number only: a submission no longer known is begun again.)
        let known = memo.head.as_ref().is_some_and(|w| w.strong_count() > 0 && std::ptr::eq(w.as_ptr() as *const (), at as *const ()));
        if !known {
            memo.early = Early::default();
            memo.head = None;
        }
        if memo.early.seen(at) >= ready {
            return;
        }
        // Not while another submission is prepared (it may be refreshing
        // the same copies): looked at again at the next poll.
        let Ok(_submitting) = host.submitted.try_lock() else {
            COUNTS[4].fetch_add(1, Relaxed);
            return;
        };
        memo.head = Some(std::sync::Arc::downgrade(head));
        let range = memo.early.next(at, ready);
        let runs: Vec<&HostList> = lists[range.clone()].iter().filter_map(|&back| crate::list::host_list(back?)).collect();
        COUNTS[1].fetch_add(range.len() as u64, Relaxed);
        if runs.is_empty() {
            return;
        }
        if late() && late_blocked(&runs).is_some() {
            COUNTS[3].fetch_add(runs.len() as u64, Relaxed);
            // (What they write is still left out of later lists.)
            let writes: Vec<_> = runs
                .iter()
                .map(|l| {
                    let mut d = l.deferred();
                    let w = d.ensure_summary().gpu_writes.iter().map(|g| std::sync::Arc::as_ptr(&g.0) as usize).collect();
                    (Vec::new(), w)
                })
                .collect();
            memo.early.gather(&writes, |_| true);
            return;
        }
        let mut copies: ByCopy<std::sync::Arc<crate::shadow::Shadow>> = ByCopy::default();
        let mut found = Vec::with_capacity(runs.len());
        for list in &runs {
            let mut deferred = list.deferred();
            let summary = deferred.ensure_summary();
            let mut reads = Vec::with_capacity(summary.front_copies.len());
            for (shadow, from, to, _) in &summary.front_copies {
                let key = std::sync::Arc::as_ptr(shadow) as usize;
                copies.entry(key).or_insert_with(|| shadow.clone());
                reads.push((key, *from, *to));
            }
            let writes = summary.gpu_writes.iter().map(|g| std::sync::Arc::as_ptr(&g.0) as usize).collect();
            found.push((reads, writes));
        }
        let spans: Vec<(std::sync::Arc<crate::shadow::Shadow>, usize, usize)> = memo
            .early
            .gather(&found, |key| copies.get(&key).is_none_or(|s| s.writes_pending()))
            .into_iter()
            .filter_map(|(key, from, to)| Some((copies.get(&key)?.clone(), from, to)))
            .collect();
        if spans.is_empty() {
            return;
        }
        let mut stage = crate::timeline::span("early: asking the write watch");
        let ranges: Vec<(usize, usize)> = spans.iter().filter(|s| s.0.asked_ahead()).map(|s| (s.1, s.2)).collect();
        let guarded: Vec<(usize, usize)> = spans.iter().filter(|s| s.0.guarded_copy()).map(|s| (s.1, s.2)).collect();
        crate::watch::ask_once(&ranges);
        crate::watch::guard_ahead(&guarded);
        stage.next("early: refreshes while the last lists are translated");
        let n = spans.len() as u64;
        let mut batch = RecycledBatch::take();
        batch.refresh_spans(spans, Vec::new(), crate::timeline::span("early: the spans"));
        crate::watch::ask_once_end();
        stage.end();
        COUNTS[2].fetch_add(n, Relaxed);
        let before = COUNTS[0].fetch_add(1, Relaxed);
        // (At 1, 2, 4, ... looks.)
        if (before + 1).is_power_of_two() {
            let [looks, lists, spans, blocked, put_off] = COUNTS.each_ref().map(|c| c.load(Relaxed));
            tracing::info!(
                looks,
                lists,
                spans,
                lists_left_for_flights = blocked,
                looks_put_off = put_off,
                "host copies refreshed while a submission's last lists are translated (VICTORY_EARLY_REFRESH=1), since the start"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lists looked at are the translated ones before the first that
    /// waits for a memory value, whatever comes behind.
    #[test]
    fn only_the_translated_lists_before_a_wait_are_ready() {
        assert_eq!(ready([(true, false), (true, false), (false, false), (true, false)].into_iter()), 2);
        assert_eq!(ready([(true, false), (true, true), (true, false)].into_iter()), 1);
        assert_eq!(ready([(false, false), (true, false)].into_iter()), 0);
        assert_eq!(ready(std::iter::empty()), 0);
    }

    /// A list is looked at once: the next look takes only those translated
    /// since, and nothing when none was.
    #[test]
    fn each_list_is_looked_at_once() {
        let mut early = Early::default();
        assert_eq!(early.next(7, 2), 0..2);
        assert_eq!(early.next(7, 2), 2..2);
        assert_eq!(early.next(7, 5), 2..5);
        assert_eq!(early.next(7, 5), 5..5);
        assert_eq!((early.seen(7), early.seen(8)), (5, 0));
    }

    /// A second submission comes to the head while the first's lists were
    /// looked at in part: it begins at its own first list, and what the card
    /// writes in the first one's lists is not carried over to it.
    #[test]
    fn a_second_submission_begins_again() {
        let mut early = Early::default();
        assert_eq!(early.next(7, 2), 0..2);
        let lists = vec![(vec![(1, 0, 64)], vec![1])];
        assert_eq!(early.gather(&lists, |_| false), [(1, 0, 64)]);
        assert_eq!(early.next(9, 1), 0..1);
        assert_eq!(early.gather(&lists, |_| false), [(1, 0, 64)], "copy 1 was written in the other submission");
        // And back: a number seen before is another submission now.
        assert_eq!(early.next(7, 3), 0..3);
    }

    /// A copy the card writes in a list is left out of the later lists of
    /// the same submission, in this look and in the next ones.
    #[test]
    fn a_copy_written_earlier_is_left_out_later() {
        let mut early = Early::default();
        early.next(3, 1);
        let first = vec![(vec![(1, 0, 64), (2, 0, 64)], vec![2])];
        assert_eq!(early.gather(&first, |_| false), [(1, 0, 64), (2, 0, 64)]);
        early.next(3, 2);
        let second = vec![(vec![(1, 64, 128), (2, 64, 128)], vec![])];
        assert_eq!(early.gather(&second, |_| false), [(1, 64, 128)]);
        // Within one look too.
        let mut early = Early::default();
        early.next(4, 2);
        let both = vec![(vec![(5, 0, 8)], vec![5]), (vec![(5, 8, 16), (6, 0, 8)], vec![])];
        assert_eq!(early.gather(&both, |_| false), [(5, 0, 8), (6, 0, 8)]);
    }

    /// One span per copy over the lists of a look, empty spans and the copies
    /// named left out.
    #[test]
    fn spans_join_per_copy() {
        let mut early = Early::default();
        early.next(1, 2);
        let lists = vec![(vec![(1, 64, 128), (2, 5, 5), (3, 0, 8)], vec![]), (vec![(1, 0, 32)], vec![])];
        assert_eq!(early.gather(&lists, |key| key == 3), [(1, 0, 128)]);
    }
}
