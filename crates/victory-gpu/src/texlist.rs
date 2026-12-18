//! The pass that uploads textures picked by index, beside the lists
//! (`VICTORY_TEXTURE_PASS_BESIDE`, on; `=0`: in the frame's first list that
//! needs it, as before). Alone it lost at the boat save's pool (one pair,
//! 43.2 -> 38.1 fps): the threads that translate the lists then waited on the
//! staging table the pass held. With that table let go during a make
//! (`VICTORY_STAGING_MADE_FREE`), it beats the pass in the first list: pool
//! 43.9 -> 45.7 fps over 3 pairs (`docs/linux-wine.md`).
//!
//! The pass (`crate::draw`'s `heap_textures`) ran once a frame on the thread
//! that translates one list of the frame's first submission. Our submit path
//! prepares a submission only when every list of it is translated, so that
//! submission, and the frame's others behind it, waited for the pass: 25 to
//! 40 ms after a shot cut at the boat save's pool, with the card idle and the
//! title's lead thread spinning on our fence (issue #148, 2026-12-18: card
//! idle 26.0 ms of a 46.7 ms fence cycle, against 1.7 of 20.9 once the cut is
//! over; with the pass off, a timing check only, 13.0 of 34.8 ms, and 3 such
//! cycles instead of 20).
//!
//! Here the pass is asked for where it ran, once a frame, and runs on a
//! thread of ours into a list of ours (its carrier). Nothing waits for it:
//! the carrier of a pass that is over goes in front of the next submission
//! that is prepared ([`in_front`]), as the list of the card's steps does
//! (`crate::host`'s `card_steps`). A pass asked for while one runs follows
//! it.
//!
//! What makes that sound: with `VICTORY_SHOW_AFTER=1` (the launcher's) a slot
//! shows a texture only once the list that holds its upload has run, whatever
//! list that is, and an upload again of a texture a slot shows already is
//! seen from the carrier's submission on, at most a pass later than before.
//! Without it the pass stays where it was.
//!
//! The title's bake draws keep their own pass in their list (they sample at
//! once what it uploads). One that falls into a pass running here may find a
//! texture this pass has just staged, and take it as uploaded: no submission
//! is prepared until that pass is over and its carrier can go in front
//! ([`Passes::bake`]).
#![cfg_attr(not(windows), allow(dead_code))]

/// The passes asked for, the one that runs and the carriers of those that
/// are over, `C` each.
pub(crate) struct Passes<C> {
    /// The frame a pass was last asked for in.
    asked: Option<u64>,
    /// One runs on the thread.
    running: bool,
    /// Another was asked for while it ran: it follows.
    again: bool,
    /// A bake draw fell into the one that runs.
    hold: bool,
    /// Of the passes that are over and recorded something, in their order.
    ready: Vec<C>,
}

impl<C> Passes<C> {
    pub(crate) const fn new() -> Self {
        Self { asked: None, running: false, again: false, hold: false, ready: Vec::new() }
    }

    /// A pass is asked for in `frame`. Whether one is to be begun on the
    /// thread now: not at a frame's second asking, and not while one runs
    /// (then another follows it, [`Passes::done`]).
    pub(crate) fn ask(&mut self, frame: u64) -> bool {
        if self.asked == Some(frame) {
            return false;
        }
        self.asked = Some(frame);
        if self.running {
            self.again = true;
            return false;
        }
        self.running = true;
        true
    }

    /// The pass that ran is over; `carrier` if it recorded anything.
    /// Whether another is to be run at once.
    pub(crate) fn done(&mut self, carrier: Option<C>) -> bool {
        self.ready.extend(carrier);
        self.hold = false;
        self.running = std::mem::take(&mut self.again);
        self.running
    }

    /// A bake draw made its own pass: if one runs here, nothing is
    /// prepared until it is over ([`Passes::blocked`]).
    pub(crate) fn bake(&mut self) {
        self.hold |= self.running;
    }

    /// Whether a submission waits before it is prepared.
    pub(crate) fn blocked(&self) -> bool {
        self.hold
    }

    /// The carriers to send in front of the submission prepared now.
    pub(crate) fn take(&mut self) -> Vec<C> {
        std::mem::take(&mut self.ready)
    }
}

/// A submission of `lists` lists run in `order`, another part of it
/// beginning at each place of `order` in `parts`, with `carriers` lists
/// added behind the others: the order with those first, and the parts'
/// places in it.
pub(crate) fn front(lists: usize, carriers: usize, order: &[usize], parts: &[usize]) -> (Vec<usize>, Vec<usize>) {
    let order = (lists..lists + carriers).chain(order.iter().copied()).collect();
    let parts = parts.iter().map(|&part| part + carriers).collect();
    (order, parts)
}

#[cfg(windows)]
pub(crate) use beside::{ask, bake, in_front};

#[cfg(windows)]
mod beside {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
    use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
    use std::time::Duration;

    use super::Passes;
    use crate::list::Detached;

    /// A carrier that is closed and waits for a submission.
    struct Carrier(Detached);

    // SAFETY: D3D12 objects are free-threaded, and a closed carrier is
    // touched by nobody until a submission takes it.
    unsafe impl Send for Carrier {}

    static PASSES: Mutex<Passes<Carrier>> = Mutex::new(Passes::new());
    /// A pass is over.
    static OVER: Condvar = Condvar::new();
    /// The heap the last asking named.
    static HEAP: AtomicUsize = AtomicUsize::new(0);
    /// Since the start: passes run, carriers sent, askings that found a
    /// pass running, submissions that waited for one a bake draw fell into,
    /// and those that gave the wait up.
    static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
    /// How long a submission waits for the pass a bake draw fell into.
    const LIMIT: Duration = Duration::from_secs(2);

    fn passes() -> MutexGuard<'static, Passes<Carrier>> {
        PASSES.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the pass runs beside the lists.
    fn on() -> bool {
        static SAID: std::sync::Once = std::sync::Once::new();
        let asked = crate::toggled!("VICTORY_TEXTURE_PASS_BESIDE");
        // (Flights sent ahead: the carriers go with them. And see the
        // module's text for the slots.)
        let can = crate::host::late() && crate::descriptor::host::show_after();
        SAID.call_once(|| {
            if asked && can {
                tracing::info!(
                    "textures picked by index: the pass runs beside the lists, on a thread of ours, into a list sent in front of the next submission (VICTORY_TEXTURE_PASS_BESIDE, on; =0: in the frame's first list that needs it)"
                );
            } else {
                tracing::info!(
                    switch = asked,
                    flights_and_slots_shown_after_their_upload = can,
                    "textures picked by index: the pass runs in the frame's first list that needs it (VICTORY_TEXTURE_PASS_BESIDE=0, or on without what it needs)"
                );
            }
        });
        asked && can
    }

    /// The thread, begun once; `None` if there is none.
    fn thread() -> Option<&'static Mutex<std::sync::mpsc::Sender<()>>> {
        static THREAD: OnceLock<Option<Mutex<std::sync::mpsc::Sender<()>>>> = OnceLock::new();
        THREAD
            .get_or_init(|| {
                let (send, jobs) = std::sync::mpsc::channel::<()>();
                std::thread::Builder::new()
                    .name("victory-textures".into())
                    // (As `crate::host::aside`'s: a title write fault's
                    // exception frames go on this stack under Wine.)
                    .stack_size(16 << 20)
                    .spawn(move || {
                        crate::cores::keep_on_fast_cores("victory-textures");
                        for () in jobs {
                            loop {
                                let carrier = pass();
                                let another = passes().done(carrier);
                                OVER.notify_all();
                                if !another {
                                    break;
                                }
                            }
                        }
                    })
                    .ok()
                    .map(|_| Mutex::new(send))
            })
            .as_ref()
    }

    /// One pass over the heap last named, into a list taken now: that list
    /// closed, if the pass recorded anything. (A list that it left empty is
    /// not kept for the next pass: it remembers the textures the pass
    /// looked at, as a title's list does for one recording.)
    fn pass() -> Option<Carrier> {
        let _beside = crate::timeline::span("beside: textures picked by index");
        COUNTS[0].fetch_add(1, Relaxed);
        let Some(list) = crate::list::carrier() else {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::warn!("no host list for the pass over textures picked by index beside the lists: that frame's pass is left out")
            });
            return None;
        };
        if let Some(held) = crate::descriptor::hold_heap(HEAP.load(Relaxed))
            && !held.heap().samplers()
            && let Some(host) = held.heap().host()
        {
            // (However it ends, what it recorded is sent.)
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::draw::State::texture_pass(&list, held.heap(), host);
            }));
        }
        let empty = list.untouched() && !list.list.ordered();
        list.close();
        let carried = crate::list::carrier_closed(list);
        if empty {
            // Back to the lists that wait, as one that has run.
            crate::list::recycle(vec![carried], &[0]);
            return None;
        }
        Some(Carrier(carried))
    }

    /// The pass over `heap` is asked for, where a list would run it. False:
    /// the list runs it itself.
    pub(crate) fn ask(heap: &crate::descriptor::Heap) -> bool {
        if !on() {
            return false;
        }
        let Some(thread) = thread() else {
            return false;
        };
        HEAP.store(std::ptr::from_ref(heap) as usize, Relaxed);
        let (begin, follows) = {
            let mut passes = passes();
            let before = passes.again;
            let begin = passes.ask(crate::frame::current());
            (begin, !before && passes.again)
        };
        if follows {
            COUNTS[2].fetch_add(1, Relaxed);
        }
        if begin && thread.lock().unwrap_or_else(|e| e.into_inner()).send(()).is_err() {
            // (Not reached: the thread ends with the process.)
            passes().done(None);
            OVER.notify_all();
            return false;
        }
        true
    }

    /// A bake draw made, or left out, its own pass in its list.
    pub(crate) fn bake() {
        passes().bake();
    }

    /// The carriers that wait, put behind `lists` and in front in `order`:
    /// the order and the parts' places with them, `None` with none. Waits
    /// first for a pass a bake draw fell into.
    pub(crate) fn in_front(
        lists: &mut Vec<Detached>,
        order: &[usize],
        parts: &[usize],
    ) -> Option<(Vec<usize>, Vec<usize>)> {
        let carriers = {
            let mut passes = passes();
            if passes.blocked() {
                COUNTS[3].fetch_add(1, Relaxed);
                let _waiting = crate::timeline::span("a submission waits for the textures' pass a bake draw fell into");
                let began = std::time::Instant::now();
                while passes.blocked() {
                    let Some(left) = LIMIT.checked_sub(began.elapsed()) else {
                        COUNTS[4].fetch_add(1, Relaxed);
                        tracing::warn!(
                            limit_ms = LIMIT.as_millis() as u64,
                            "a submission waited for the pass over textures picked by index that a bake draw fell into, and goes without it: the bake may read a texture a frame early"
                        );
                        break;
                    };
                    passes = OVER.wait_timeout(passes, left).unwrap_or_else(|e| e.into_inner()).0;
                }
            }
            passes.take()
        };
        if carriers.is_empty() {
            return None;
        }
        let before = COUNTS[1].fetch_add(carriers.len() as u64, Relaxed);
        let sent = before + carriers.len() as u64;
        // (At 1, 2, 4, ... lists sent.)
        if (before + 1).next_power_of_two() <= sent {
            let [passes, _, again, waited, gave_up] = COUNTS.each_ref().map(|c| c.load(Relaxed));
            tracing::info!(
                passes,
                lists_sent = sent,
                asked_while_one_ran = again,
                submissions_that_waited_for_a_bake = waited,
                waits_given_up = gave_up,
                "textures picked by index, the pass beside the lists (VICTORY_TEXTURE_PASS_BESIDE), since the start"
            );
        }
        let (order, parts) = super::front(lists.len(), carriers.len(), order, parts);
        lists.extend(carriers.into_iter().map(|carrier| carrier.0));
        Some((order, parts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_pass_a_frame_and_its_carrier_is_taken_once() {
        let mut passes = Passes::new();
        assert!(passes.ask(7), "the frame's first asking begins a pass");
        assert!(!passes.ask(7), "its second does not");
        assert!(passes.take().is_empty(), "nothing to send while it runs");
        assert!(!passes.done(Some("a")), "nothing was asked meanwhile");
        assert_eq!(passes.take(), ["a"]);
        assert!(passes.take().is_empty(), "a carrier goes with one submission");
        assert!(!passes.ask(7), "still the same frame");
        assert!(passes.ask(8));
    }

    #[test]
    fn a_pass_asked_for_while_one_runs_follows_it() {
        let mut passes = Passes::new();
        assert!(passes.ask(1));
        // The next frame asks while the first frame's pass still runs.
        assert!(!passes.ask(2), "not two at once");
        assert!(passes.done(Some("first")), "the second frame's pass runs at once");
        // A third asking arrives after the first pass ended and changed the state.
        assert!(!passes.ask(3));
        assert!(passes.done(Some("second")), "and the third frame's after it");
        assert!(!passes.done(None), "which recorded nothing, and nothing follows");
        assert_eq!(passes.take(), ["first", "second"], "in the order the passes ran");
        assert!(passes.ask(4), "the thread is free again");
    }

    #[test]
    fn a_pass_that_recorded_nothing_sends_nothing() {
        let mut passes = Passes::<&str>::new();
        assert!(passes.ask(1));
        assert!(!passes.done(None));
        assert!(passes.take().is_empty());
    }

    #[test]
    fn a_bake_that_falls_into_a_pass_holds_submissions_until_it_is_over() {
        let mut passes = Passes::new();
        passes.bake();
        assert!(!passes.blocked(), "no pass runs: nothing to wait for");
        assert!(passes.ask(1));
        passes.bake();
        assert!(passes.blocked());
        // Asked again meanwhile: the wait ends with the pass the bake fell into,
        // not with the one that follows it.
        assert!(!passes.ask(2));
        assert!(passes.done(Some("held")));
        assert!(!passes.blocked());
        assert_eq!(passes.take(), ["held"]);
        // A second bake, after the first one's wait ended, in the pass that followed.
        passes.bake();
        assert!(passes.blocked());
        assert!(!passes.done(None));
        assert!(!passes.blocked());
        passes.bake();
        assert!(!passes.blocked(), "nothing runs any more");
    }

    #[test]
    fn carriers_run_first_and_the_parts_keep_their_lists() {
        // Three lists run as 2, 0, 1; a second part begins at the order's place 1 (list 0).
        let (order, parts) = front(3, 2, &[2, 0, 1], &[1]);
        assert_eq!(order, [3, 4, 2, 0, 1], "the carriers, behind the lists, run first and in their order");
        assert_eq!(parts, [3]);
        assert_eq!(order[parts[0]], 0, "the second part still begins at list 0");
        assert_eq!(front(3, 0, &[2, 0, 1], &[1]), (vec![2, 0, 1], vec![1]), "none: as it was");
        assert_eq!(front(1, 1, &[0], &[]), (vec![1, 0], vec![]));
    }
}
