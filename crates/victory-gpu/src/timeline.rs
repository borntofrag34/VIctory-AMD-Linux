//! Diagnostics: a timeline of a few frames. `VICTORY_TIMELINE=<file>` writes
//! one, from the first present after `VICTORY_TIMELINE_AT` seconds (60) on
//! and for `VICTORY_TIMELINE_FRAMES` frames (3);
//! `VICTORY_TIMELINE=<from s>[+<from s>..],<frames>,<file>` one for each of
//! the times (each in a file of its own, the second in its name): a Chrome trace (JSON, for
//! `chrome://tracing` or Perfetto) and beside it a text summary (`.txt`)
//! with the chain of work and waits each frame's present came out of.
//!
//! What is recorded while it runs, by every thread:
//! - spans of ours ([`span`]): the title's calls, the submitting thread's
//!   stages, the relay's, the pools' jobs, texture and streaming work;
//! - waits and the wake-ups that end them ([`hooks`]): the functions the
//!   title's threads wait with (its imports are bound to wrappers) and those
//!   our own code does (the entries of our own import table: every contended
//!   lock, condition and park of the standard library is a `WaitOnAddress`),
//!   each with the thread that woke it and where it waited;
//! - kernel calls on the address space that took long;
//! - the card: when each submission began and ended on it (timestamps).
//!
//! Without the variable nothing is wrapped and a span is one load of a
//! flag; a build without `diagnostics` has nothing of it.

#[cfg(all(windows, feature = "diagnostics"))]
mod hooks;
#[cfg(all(windows, feature = "diagnostics"))]
mod record;
#[cfg(all(windows, feature = "diagnostics"))]
mod report;

#[cfg(all(windows, feature = "diagnostics"))]
pub use hooks::import;
#[cfg(all(windows, feature = "diagnostics"))]
pub use record::{Span, span};
#[cfg(all(windows, feature = "diagnostics"))]
pub(crate) use record::{called, card_wait, lasted, noted, on, ours, polled, presented, sent, ticks, title_thread, told};
#[cfg(all(windows, feature = "diagnostics"))]
#[allow(unused_imports)]
pub(crate) use record::{Ours, ours_done};

/// For tests: what this thread records while `f` runs, each event as its
/// kind's name, its own name, its microseconds, and its two numbers.
#[cfg(all(test, windows, feature = "diagnostics"))]
pub(crate) fn recorded_in_test(f: impl FnOnce()) -> Vec<(String, &'static str, u64, u64, u64)> {
    let _one = record::IN_TEST.lock().unwrap_or_else(|e| e.into_inner());
    record::make_room();
    record::begin();
    f();
    let data = record::end();
    let me = record::thread();
    data.events
        .iter()
        .filter(|e| e.thread == me)
        .map(|e| (format!("{:?}", e.kind), e.name, record::micros(e.t1 - e.t0), e.a, e.b))
        .collect()
}

/// A span of ours: from where it is made until it is dropped.
#[cfg(not(all(windows, feature = "diagnostics")))]
pub struct Span;

#[cfg(not(all(windows, feature = "diagnostics")))]
impl Span {
    /// The span ends here and another begins.
    #[inline(always)]
    pub fn next(&mut self, _name: &'static str) {}

    /// The span ends here.
    #[inline(always)]
    pub fn end(self) {}
}

/// A span named `name`.
#[cfg(not(all(windows, feature = "diagnostics")))]
#[inline(always)]
pub fn span(_name: &'static str) -> Span {
    Span
}

/// Our short calls that the title's threads make many times a frame, by
/// kind: in a timeline each is timed and joined into runs (`ours`), so that a
/// frame's chain names them where it went through the title's threads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
pub(crate) enum OurKind {
    /// A list call written down for our threads to translate (`VICTORY_THIN`).
    Written,
    /// A view made by the title's `Create*View` calls (descriptor records and
    /// their mirroring).
    Views,
    /// The title's `CopyDescriptors*` calls.
    Copies,
    /// Our look at what the title's `memcpy`/`memmove` copied into its view
    /// heap (`VICTORY_PORT_DESCRIPTORS`), the copy itself left out.
    HeapCopies,
}

#[allow(dead_code)]
impl OurKind {
    pub(crate) const COUNT: usize = 4;
    pub(crate) const ALL: [OurKind; Self::COUNT] = [OurKind::Written, OurKind::Views, OurKind::Copies, OurKind::HeapCopies];

    /// The cause a run of them is in a chain, and one long call's span.
    pub(crate) fn names(self) -> (&'static str, &'static str) {
        match self {
            OurKind::Written => ("ours: list calls written down", "ours: a long list call written down"),
            OurKind::Views => ("ours: views made", "ours: a long view made"),
            OurKind::Copies => ("ours: descriptor copies", "ours: a long descriptor copy"),
            OurKind::HeapCopies => ("ours: the title's copies into its view heap looked at", "ours: a long look at a copy into the view heap"),
        }
    }
}

/// One of our short calls made many times a frame (see the diagnostics
/// build's `record::Ours`): nothing here.
#[cfg(not(all(windows, feature = "diagnostics")))]
pub(crate) struct Ours;

/// See [`Ours`].
#[cfg(not(all(windows, feature = "diagnostics")))]
#[inline(always)]
pub(crate) fn ours(_kind: OurKind) -> Ours {
    Ours
}

/// See [`Ours`].
#[cfg(not(all(windows, feature = "diagnostics")))]
#[inline(always)]
#[allow(dead_code)]
pub(crate) fn ours_done() {}
