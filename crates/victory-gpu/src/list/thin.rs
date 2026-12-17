//! List calls that only write down their arguments (`VICTORY_THIN=1`); what
//! they mean is worked out by threads of ours, beside the title's.
//!
//! Why: the title makes 45,000 to 60,000 list calls a frame. Each was
//! translated inside the call, 3.5 us of it, 160 to 190 ms of processor time a
//! frame on the title's five recording threads; its own code between the calls
//! is a tenth of that. Nothing else of the title's frame could go on
//! meanwhile: recording took 55 of 65 ms, and behind it the card stood idle
//! for half the frame (timeline waits-3). On the console such a call writes a
//! few words into the list's memory and the card reads them when the list
//! runs. So it is here now: a call appends its arguments (and copies of what
//! they point at) to a stream of words; threads of ours run the stream, call
//! by call and in order, through the list methods there were before, on a list
//! of ours ([`Recording::back`]) that the title never sees. They begin while
//! the title still records (every [`CHUNK`] words are handed over), several
//! lists at a time. A submission goes into the line of submissions
//! (`crate::queue::behind`) as it was made, by the recordings' names; the
//! thread that serves the line goes on with it when they are translated.
//!
//! What may be looked at later than before, and why that is all right: all
//! that the card of the console looks at when the list runs (descriptor heaps,
//! constants, upload memory, indirect arguments): it must stay as it is until
//! the list has run, and no fence behind the list is set before. What D3D12
//! reads at the call is copied at the call: the arrays and structures passed,
//! and the render target and depth views, whose slots may be written again
//! right after. Objects named (pipelines, resources) must live until the list
//! has run; a recording the title resets or releases without submitting it is
//! not run any further.

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::descriptor::RtvRecord;
use crate::draw::{IndexView, VertexView};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

/// Words after which a stream is handed to the translating threads.
const CHUNK: usize = 1024;

/// Whether list calls are only written down (`VICTORY_THIN=1`; needs the line
/// of submissions, which it turns on).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        wanted() && crate::host::host().is_some() && crate::queue::line_on() && {
            start();
            true
        }
    })
}

/// Whether a draw with `pipeline` bound is translated at the call
/// (`VICTORY_THIN_BAKE`, on unless 0; `crate::draw::thin_bake`): a list that
/// binds a pipeline of the title's decoration bake is translated at the
/// title's calls from that bind on, until it binds another pipeline, once
/// what it and every other list handed over before is translated.
///
/// Why: the pass ahead of a bake draw (`crate::draw` `State::early_textures`)
/// uploads into the bake's list every texture slot due at that moment, and a
/// slot that is not due any more was taken by a list recorded, and so
/// submitted, before. That holds when each call is translated at the call.
/// Translated later and several lists at a time, a list recorded after the
/// bake's (and submitted after it) could take a slot first: the bake then
/// sampled a texture whose upload had not run, blocks of coloured noise baked
/// into clothes for the whole scene (the opening of a new game). A frame has
/// a handful of bake draws (MJ26gaming/victory-rdna4 c354528b,
/// fcompanies/victory-linux-rdna4 c63780a7).
fn bakes(pipeline: This) -> bool {
    !pipeline.is_null() && crate::draw::thin_bake() && crate::draw::bake_pipeline(pipeline)
}

/// Whether it is asked for.
pub(crate) fn wanted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THIN").is_some_and(|v| v == "1"))
}

/// What a title list keeps: the recording being written and the words of it
/// not handed over yet.
#[derive(Default)]
pub(super) struct Front {
    recording: Option<Arc<Recording>>,
    words: Vec<u64>,
    closed: bool,
    submitted: bool,
    /// Calls are translated here, at the call ([`bakes`]).
    here: bool,
    /// The words written of the recording so far, and whether its last ones
    /// are being written ([`Front::close`]).
    count: u32,
    closing: bool,
    /// Diagnostics (`VICTORY_CARD_MARKS=1`): the title's render phase the
    /// words not handed over yet were written in (`None`: none written yet),
    /// for [`Front::phase_word`].
    #[cfg(feature = "diagnostics")]
    phase: Option<u32>,
}

impl Drop for Front {
    fn drop(&mut self) {
        self.leave();
    }
}

impl Front {
    /// Lets go of the recording there is: one never submitted is not run any
    /// further.
    fn leave(&mut self) {
        if let Some(recording) = self.recording.take()
            && !self.submitted
        {
            recording.abandoned.store(true, Release);
            if descriptor_gate() {
                WORK.notify_all();
            }
        }
        drop_untranslated_hwrt(&self.words);
        self.words.clear();
        #[cfg(feature = "diagnostics")]
        {
            self.phase = None;
        }
    }

    /// Diagnostics (`VICTORY_CARD_MARKS=1`, `crate::host::rtstamps`): the
    /// title's render phase this thread records in now, written down ahead
    /// of the call when it is another than the last one written, and at the
    /// start of each stream handed over (its translating thread may be
    /// another than the last one's). The thread that translates the stream
    /// takes it ([`translate`]), so that its marks go to the phase the title
    /// made the calls in. Calls translated at the call ([`Self::here`]) are
    /// on the title's thread, in its phase.
    #[cfg(feature = "diagnostics")]
    #[inline]
    fn phase_word(&mut self) {
        if !self.here && crate::host::rtstamps::marks_on() {
            self.note_phase(crate::host::rtstamps::phase());
        }
    }

    /// [`Self::phase_word`] of `phase`.
    #[cfg(feature = "diagnostics")]
    fn note_phase(&mut self, phase: u32) {
        if self.phase != Some(phase) {
            self.phase = Some(phase);
            self.words.push(PHASE | 1 << 16);
            self.words.push(u64::from(phase));
        }
    }

    /// Begins a recording, with `pipeline` bound.
    pub(super) fn begin(&mut self, kind: u32, pipeline: This) {
        self.leave();
        let recording = Arc::new(Recording::new(kind));
        if crate::draw::thin_bake() {
            let mut live = held(&LIVE);
            if live.len() >= 256 && live.len().is_power_of_two() {
                live.retain(|r| r.strong_count() > 0);
            }
            live.push(Arc::downgrade(&recording));
        }
        self.recording = Some(recording);
        self.closed = false;
        self.submitted = false;
        self.here = false;
        self.count = 0;
        self.closing = false;
        self.bind(pipeline);
        self.put(RESET, &[pipeline as u64]);
    }

    /// Title pipeline `pipeline` is bound: [`Self::bound`], or from a skinning
    /// program's on (`VICTORY_HWRT_SKIN_HERE`, [`crate::hwrt::skin_here`]) the
    /// calls are translated at the call until another pipeline is bound.
    fn bind(&mut self, pipeline: This) {
        if !crate::hwrt::skins(pipeline) {
            self.bound(bakes(pipeline));
            return;
        }
        if self.here || self.closed {
            return;
        }
        let Some(recording) = self.recording.clone() else { return };
        self.hand_over();
        let began = crate::clock::Instant::now();
        recording.help();
        recording.caught_up();
        let waited = began.elapsed().as_micros() as u64;
        self.here = true;
        let n = SKIN_SPANS[0].fetch_add(1, Relaxed) + 1;
        let all = SKIN_SPANS[1].fetch_add(waited, Relaxed) + waited;
        if n <= 2 || (n >= 1024 && n.is_power_of_two()) {
            tracing::info!(
                spans_so = n,
                waited_us = all,
                "a written-down list binds a skinning program: its calls are translated at the call to the next pipeline (VICTORY_HWRT_SKIN_HERE)"
            );
        }
    }

    /// A pipeline is bound: whether one of the bake's ([`bakes`]). From one
    /// on calls are translated at the call, once what every list handed over
    /// before is translated; from another one on they are written down again.
    fn bound(&mut self, bakes: bool) {
        if bakes == self.here || self.closed {
            return;
        }
        if !bakes {
            self.here = false;
            return;
        }
        let Some(recording) = self.recording.clone() else { return };
        self.hand_over();
        let began = crate::clock::Instant::now();
        recording.help();
        let live: Vec<Arc<Recording>> = held(&LIVE).iter().filter_map(std::sync::Weak::upgrade).collect();
        for other in live.iter().filter(|r| !Arc::ptr_eq(r, &recording)) {
            other.caught_up();
        }
        recording.caught_up();
        let waited = began.elapsed().as_micros() as u64;
        STATS[5].fetch_add(waited, Relaxed);
        self.here = true;
        let n = BAKE_LISTS.fetch_add(1, Relaxed) + 1;
        if n <= 8 || n.is_power_of_two() {
            tracing::info!(
                lists_so = n,
                waited_us = waited,
                others = live.len().saturating_sub(1),
                "a written-down list binds a pipeline of the decoration bake: its calls are translated at the call from here on (VICTORY_THIN_BAKE)"
            );
        }
    }

    /// Translates what was written just now, here ([`Self::here`]).
    fn run_here(&mut self) {
        let Some(recording) = &self.recording else { return };
        let words = std::mem::take(&mut self.words);
        #[cfg(feature = "diagnostics")]
        {
            self.phase = None;
        }
        self.count += words.len() as u32;
        let draw = words.first().is_some_and(|&w| {
            let op = w & 0xffff;
            op == Plain::DRAW as u64 || op == Plain::DRAW_INDEXED as u64 || op == Plain::EXECUTE_INDIRECT as u64
        });
        STATS[4].fetch_add(u64::from(draw), Relaxed);
        recording.translate_one(words);
    }

    #[inline]
    fn put(&mut self, op: u64, args: &[u64]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        // Diagnostics: a list call written down, timed in a timeline (the
        // title's threads make tens of thousands a frame, under no span); one
        // translated at the call is timed as list calls are.
        let _written = (!self.here).then(|| crate::timeline::ours(crate::timeline::OurKind::Written));
        #[cfg(feature = "diagnostics")]
        self.phase_word();
        self.words.push(op | (args.len() as u64) << 16);
        self.words.extend_from_slice(args);
        if self.here {
            self.run_here();
        } else if self.words.len() >= CHUNK {
            self.hand_over();
        }
    }

    /// [`Self::put`] of some words and then the bytes of some things.
    fn put_with(&mut self, op: u64, args: &[u64], blobs: &[&[u8]]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        // Diagnostics: as in `put`.
        let _written = (!self.here).then(|| crate::timeline::ours(crate::timeline::OurKind::Written));
        #[cfg(feature = "diagnostics")]
        self.phase_word();
        let at = self.words.len();
        self.words.push(0);
        self.words.extend_from_slice(args);
        for blob in blobs {
            let from = self.words.len();
            self.words.resize(from + blob.len().div_ceil(8), 0);
            // SAFETY: the words just made hold the bytes; plain data.
            unsafe {
                std::ptr::copy_nonoverlapping(blob.as_ptr(), self.words.as_mut_ptr().add(from).cast(), blob.len())
            };
        }
        let len = (self.words.len() - at - 1) as u64;
        self.words[at] = op | len << 16;
        if self.here {
            self.run_here();
        } else if self.words.len() >= CHUNK {
            self.hand_over();
        }
    }

    fn hand_over(&mut self) {
        let Some(recording) = &self.recording else { return };
        if self.words.is_empty() {
            return;
        }
        let fresh = held(&WORDS).pop().unwrap_or_else(|| Vec::with_capacity(CHUNK + 256));
        let words = std::mem::replace(&mut self.words, fresh);
        #[cfg(feature = "diagnostics")]
        {
            self.phase = None;
        }
        self.count += words.len() as u32;
        CHUNKS.fetch_add(1, Relaxed);
        let schedule = {
            let mut inner = held(&recording.inner);
            inner.words = self.count;
            inner.whole = self.closing;
            inner.chunks.push_back(words);
            inner.handed += 1;
            !std::mem::replace(&mut inner.scheduled, true)
        };
        if schedule {
            held(&READY).ready.push_back(recording.clone());
            WORK.notify_one();
        }
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closing = true;
        self.put(CLOSE, &[]);
        self.closed = true;
        self.hand_over();
    }
}

/// Streams' memory to use again.
static WORDS: Mutex<Vec<Vec<u64>>> = Mutex::new(Vec::new());
static READY: Mutex<WorkQueue> = Mutex::new(WorkQueue { ready: VecDeque::new(), parked: VecDeque::new() });
static WORK: Condvar = Condvar::new();
/// Lists of ours nobody uses, closed.
static BACKS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// The recordings begun while [`bakes`] is on, for [`Front::bound`] (some
/// are gone).
static LIVE: Mutex<Vec<std::sync::Weak<Recording>>> = Mutex::new(Vec::new());
/// Since the start: lists that went over to translating at the call
/// ([`bakes`]).
static BAKE_LISTS: AtomicU64 = AtomicU64::new(0);
/// [`Front::bind`]: the spans translated at the call for a skinning program,
/// and the microseconds the title waited for what was written before them.
static SKIN_SPANS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Since the last line of the log: streams handed over; calls translated and
/// the microseconds that took (all threads), recordings translated, and
/// recordings let go of in the middle; draws of the bake translated at the
/// call ([`bakes`]) and the microseconds the title waited before them.
static CHUNKS: AtomicU64 = AtomicU64::new(0);
static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static PARKS: AtomicU64 = AtomicU64::new(0);
/// Since the last line of the log: the recordings a title's thread took out
/// of [`READY`] and translated itself ([`Recording::help`]), and the
/// microseconds that took.
static HELPED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether a title's thread that is about to wait for its own list's calls
/// to be translated translates them itself when no thread of ours has taken
/// them yet ([`Recording::help`]; `VICTORY_WAITER_TRANSLATES=1`; off by
/// default).
///
/// Why it was tried: at the pool's shot cuts the threads of ours are all
/// busy, and the upscaler's list (one piece of under [`CHUNK`] words, handed
/// over at the FidelityFX call) waited in [`READY`] behind other lists'
/// pieces before anyone translated it, while the title's thread stood
/// waiting for it in [`for_external`]: 3.5 ms a frame on a slow frame after
/// a cut, 1.6 on the others, and as long again for the binds that wait for
/// their list ([`Front::bind`], [`Front::bound`]) (timelines dq1-tlb/tlc,
/// #148).
///
/// Why it is off: those waits go (none of the upscaler's in timeline
/// dq2-tlc), and the frame waits as long at its present instead, for the
/// line of submissions, which waits for the same backlog of the threads of
/// ours; the slow frames after a cut grew in number in three pairs of runs
/// out of three and their p90 low fell (series dqs1-dqs3, #148).
fn waiter_translates() -> bool {
    crate::titlewrite::asked_for!("VICTORY_WAITER_TRANSLATES")
}

fn descriptor_gate() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_THIN_GATE").is_some_and(|v| v == "1"))
}

fn descriptor_pressure() -> bool {
    crate::descriptor::with_view_heap(crate::descriptor::host::HostHeap::dynamic_pressure).unwrap_or(false)
}

/// Parked recordings are still scheduled. They return when the view heap
/// has room or someone needs them to finish before more work can be sent.
#[derive(Default)]
struct WorkQueue {
    ready: VecDeque<Arc<Recording>>,
    parked: VecDeque<Arc<Recording>>,
}

impl WorkQueue {
    fn take(&mut self, pressure: bool) -> Option<Arc<Recording>> {
        let next = self.parked.iter().position(|recording| !recording.held_back(pressure));
        next.and_then(|at| self.parked.remove(at)).or_else(|| self.ready.pop_front())
    }
}

fn held<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One recording of a title list: what was written of it and not translated
/// yet, and the list of ours it goes to.
pub(crate) struct Recording {
    kind: u32,
    inner: Mutex<Inner>,
    /// Translated to its end.
    done: AtomicBool,
    moved: Condvar,
    abandoned: AtomicBool,
    /// The submission queue or a synchronous submit needs this recording.
    priority: AtomicBool,
    /// The title needs the open back list for a synchronous host API call.
    waiting_for_back: AtomicBool,
}

#[derive(Default)]
struct Inner {
    chunks: VecDeque<Vec<u64>>,
    /// Streams translated (commands may name places in them until the end).
    kept: Vec<Vec<u64>>,
    /// It is among [`READY`] or being translated.
    scheduled: bool,
    /// The list of ours (0: none yet).
    back: usize,
    /// That list was closed by the stream.
    closed: bool,
    /// Streams handed over, and of them translated (in order).
    handed: u64,
    translated: u64,
    /// Threads waiting in [`Recording::caught_up`].
    waiters: u32,
    /// The words handed over so far, and whether that is all of it.
    words: u32,
    whole: bool,
}

impl Recording {
    fn new(kind: u32) -> Self {
        Recording {
            kind,
            inner: Mutex::default(),
            done: AtomicBool::new(false),
            moved: Condvar::new(),
            abandoned: AtomicBool::new(false),
            priority: AtomicBool::new(false),
            waiting_for_back: AtomicBool::new(false),
        }
    }

    pub(crate) fn done(&self) -> bool {
        self.done.load(Acquire)
    }

    pub(crate) fn prefer(&self) {
        if descriptor_gate() && !self.priority.swap(true, Release) {
            WORK.notify_all();
        }
    }

    fn held_back(&self, pressure: bool) -> bool {
        pressure
            && !self.priority.load(Acquire)
            && !self.waiting_for_back.load(Acquire)
            && !self.abandoned.load(Acquire)
    }

    /// Waits until it is translated.
    pub(crate) fn wait(&self) {
        self.prefer();
        let mut inner = held(&self.inner);
        while !self.done() {
            inner = self.moved.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// The list of ours it went to (null: it was never begun).
    pub(crate) fn back(&self) -> This {
        held(&self.inner).back as This
    }

    /// The words it is expected to have, for the host list it takes
    /// (`sized`): what it has, if all of it is handed over (a recording under
    /// [`CHUNK`] words is, in one piece, when it closes: nine in ten); else
    /// it is one of the large ones, and how large is not known. (What the
    /// same title list recorded lately says nothing: the title takes its
    /// lists in turn, and of 23 recordings of 2,048 words and more a frame
    /// at the pool 21 followed a smaller one on their list, run
    /// cmp-i131-s8-c1-off.)
    fn expected(inner: &Inner) -> u32 {
        if inner.whole { inner.words } else { u32::MAX }
    }

    /// Translates what there is.
    fn run(self: &Arc<Self>) {
        loop {
            let (chunk, back) = {
                let mut inner = held(&self.inner);
                if descriptor_gate() && !inner.chunks.is_empty() && self.held_back(descriptor_pressure()) {
                    drop(inner);
                    held(&READY).parked.push_back(self.clone());
                    PARKS.fetch_add(1, Relaxed);
                    return;
                }
                let Some(chunk) = inner.chunks.pop_front() else {
                    inner.scheduled = false;
                    if self.waiting_for_back.load(Acquire) {
                        self.moved.notify_all();
                    }
                    return;
                };
                let back = if inner.back == 0 { Err(Self::expected(&inner)) } else { Ok(inner.back as This) };
                (chunk, back)
            };
            // (Not under the recording's lock, which the title's thread
            // hands over through: nobody else gives this recording its list
            // while it is scheduled.)
            let back = back.unwrap_or_else(|expected| {
                let back = back_list(self.kind, expected);
                held(&self.inner).back = back as usize;
                back
            });
            let closed = self.translate_on(back, &chunk);
            self.translated(chunk, closed, true);
        }
    }

    /// Before a title's thread waits for what was handed over of this
    /// recording to be translated ([`for_external`], [`Front::bind`],
    /// [`Front::bound`]): if it is in [`READY`], no thread of ours has taken
    /// it yet, and this thread takes it out and translates it here, as a
    /// thread of ours would ([`Self::run`]). One that a thread of ours runs
    /// is left to it (`VICTORY_WAITER_TRANSLATES=1`, [`waiter_translates`];
    /// off by default).
    fn help(self: &Arc<Self>) {
        self.help_if(waiter_translates());
    }

    /// [`Self::help`] with the switch `on`: whether it was translated here.
    fn help_if(self: &Arc<Self>, on: bool) -> bool {
        if !on {
            return false;
        }
        let Some(recording) = self.taken_from_ready() else { return false };
        // Diagnostics: named so in a timeline's chains.
        let _span = crate::timeline::span(
            "ours: a title's thread translates its own list's calls before it would wait for them (VICTORY_WAITER_TRANSLATES)",
        );
        let began = crate::clock::Instant::now();
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| recording.run())).is_err() {
            crate::host::fail(format_args!("a title's thread that translated its own list's calls panicked"));
        }
        HELPED[0].fetch_add(1, Relaxed);
        HELPED[1].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        true
    }

    /// This recording, taken out of [`READY`] if it is there: then nobody
    /// translates it (a thread of ours takes it out before it runs it, and a
    /// recording is in [`READY`] once at most, [`Front::hand_over`]).
    fn taken_from_ready(self: &Arc<Self>) -> Option<Arc<Recording>> {
        let mut work = held(&READY);
        let at = work.ready.iter().position(|r| Arc::ptr_eq(r, self))?;
        work.ready.remove(at)
    }

    /// Waits until all that was handed over of it by now is translated.
    fn caught_up(&self) {
        // Diagnostics: a wait in it is named so in a timeline's chains.
        let _span = crate::timeline::span("ours: a list's calls handed over are translated first (a skinning or bake pipeline bound)");
        // (Parked by `VICTORY_THIN_GATE`, it would wait for room the title's
        // submissions make, and the title waits here.)
        self.prefer();
        let mut inner = held(&self.inner);
        let target = inner.handed;
        inner.waiters += 1;
        while inner.translated < target {
            inner = self.moved.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
        inner.waiters -= 1;
    }

    /// Translates `words` here: nothing of it is handed over nor being
    /// translated elsewhere ([`Front::here`]).
    fn translate_one(&self, words: Vec<u64>) {
        let back = {
            let mut inner = held(&self.inner);
            if inner.back == 0 {
                // (A list of the decoration bake, translated at its calls
                // from its first one on: a handful a frame, taken as small.)
                inner.back = back_list(self.kind, 0) as usize;
            }
            inner.back as This
        };
        let closed = self.translate_on(back, &words);
        self.translated(words, closed, false);
    }

    /// [`translate`] of a stream, counted; whether it closed the list.
    fn translate_on(&self, back: This, stream: &[u64]) -> bool {
        let began = crate::clock::Instant::now();
        let (calls, closed) = translate(back, stream, || self.abandoned.load(Acquire));
        STATS[0].fetch_add(calls, Relaxed);
        STATS[1].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        closed
    }

    /// A stream is translated (`handed`: one that was handed over).
    fn translated(&self, chunk: Vec<u64>, closed: bool, handed: bool) {
        let mut inner = held(&self.inner);
        inner.kept.push(chunk);
        if handed {
            inner.translated += 1;
            if inner.waiters > 0 {
                self.moved.notify_all();
            }
        }
        if closed {
            inner.closed = true;
            // (Before it is said done: the submission takes the host list.)
            if inner.back != 0 {
                // SAFETY: the list of ours this recording alone translates into.
                super::carried(unsafe { &mut *(inner.back as *mut List) });
            }
            let kept = std::mem::take(&mut inner.kept);
            self.done.store(true, Release);
            self.moved.notify_all();
            drop(inner);
            give_back(kept);
            STATS[2].fetch_add(1, Relaxed);
            crate::queue::line_moved();
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        for chunk in &inner.chunks {
            drop_untranslated_hwrt(chunk);
        }
        give_back(inner.chunks.drain(..).chain(std::mem::take(&mut inner.kept)).collect());
        if inner.back != 0 {
            if !inner.closed {
                // Left in the middle.
                STATS[3].fetch_add(1, Relaxed);
                super::close(inner.back as This);
            }
            held(&BACKS).push(inner.back);
        }
    }
}

fn give_back(streams: Vec<Vec<u64>>) {
    let mut words = held(&WORDS);
    for mut s in streams {
        if words.len() < 1024 && s.capacity() <= 16 * CHUNK {
            s.clear();
            words.push(s);
        }
    }
}

/// A list of ours, closed, for a recording expected to have `expected`
/// words: with `VICTORY_LIST_BY_SIZE` (`sized`) its host list is taken here,
/// by that size, and not left in it at its last submission.
fn back_list(kind: u32, expected: u32) -> This {
    let want = super::wanted_class(expected);
    let back = held(&BACKS).pop();
    if let Some(back) = back {
        // SAFETY: a list of ours nobody uses.
        let list = unsafe { &mut *(back as *mut List) };
        list.kind = kind;
        list.recorded = 0;
        if list.host.is_none() && super::bare() {
            // (Open as it comes; the recording begins with a reset, which
            // wants it closed, as the one a submission leaves is.)
            list.host = super::fresh_list_of(want);
            super::close(back as This);
        }
        return back as This;
    }
    let list: This = Box::into_raw(super::boxed(kind, std::ptr::null(), false, want)).cast_const().cast();
    super::close(list);
    list
}

/// Diagnostics: how many of the translating threads take work while
/// `VICTORY_AB` has `VICTORY_THIN_FEWER` on (`VICTORY_THIN_FEWER_THREADS`,
/// 6): two numbers of threads by turns in one run. The others sleep.
#[cfg(feature = "diagnostics")]
fn fewer() -> Option<usize> {
    crate::ab::pick("VICTORY_THIN_FEWER")?.then(|| {
        static MOST: OnceLock<usize> = OnceLock::new();
        *MOST.get_or_init(|| std::env::var("VICTORY_THIN_FEWER_THREADS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(6).max(1))
    })
}

fn start() {
    let threads = std::env::var("VICTORY_THIN_THREADS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(8usize).clamp(1, 32);
    for i in 0..threads {
        let worker = move || {
            crate::cores::keep_many_on_fast_cores("victory-list");
            crate::queue::no_drain_here();
            let mut apart = false;
            loop {
                crate::cores::place_list_thread(&mut apart);
                #[cfg(feature = "diagnostics")]
                if fewer().is_some_and(|most| i >= most) {
                    // (Not on the condition: a wake-up meant for a thread
                    // that takes work must not end here.)
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    continue;
                }
                let recording = {
                    let mut work = held(&READY);
                    loop {
                        let parked = !work.parked.is_empty();
                        if let Some(recording) = work.take(parked && descriptor_pressure()) {
                            break recording;
                        }
                        work = if parked {
                            // Slots can return during landing without work
                            // being added here. Check until a list can move.
                            WORK.wait_timeout(work, std::time::Duration::from_millis(1))
                                .unwrap_or_else(|e| e.into_inner()).0
                        } else {
                            WORK.wait(work).unwrap_or_else(|e| e.into_inner())
                        };
                    }
                };
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| recording.run())).is_err() {
                    crate::host::fail(format_args!("a thread that translates lists panicked"));
                }
            }
        };
        // (8 MiB: a list's translation is deep, and the 2 MiB a thread gets
        // by default were overflowed on another machine, VIctory-NVIDIA #4811.)
        if let Err(e) = std::thread::Builder::new().name(format!("victory-list-{i}")).stack_size(8 << 20).spawn(worker) {
            tracing::warn!(error = %e, "a thread less to translate lists");
        }
    }
    tracing::info!(threads, "list calls are written down and translated by threads of ours (VICTORY_THIN=1)");
    if waiter_translates() {
        tracing::info!("a title's thread that waits for its own list's calls to be translated translates them itself when no thread of ours has taken them yet (VICTORY_WAITER_TRANSLATES=1; unset or 0: it waits)");
    } else {
        tracing::info!("a title's thread that waits for its own list's calls to be translated waits for a thread of ours (VICTORY_WAITER_TRANSLATES unset or 0; 1: it translates them itself)");
    }
    if descriptor_gate() {
        tracing::info!("thin list translation reserves descriptor space for work the queue needs (VICTORY_THIN_GATE=1)");
    }
}

/// The recordings of submitted lists, in order (one that was not begun is left
/// out).
pub(crate) fn submitted(lists: &[This]) -> Arc<[Arc<Recording>]> {
    lists
        .iter()
        .filter(|l| !l.is_null())
        .filter_map(|&l| {
            // SAFETY: the title passes its lists, which nobody records into now.
            let front = unsafe { &mut (*l.cast_mut().cast::<List>()).thin };
            front.close();
            front.submitted = true;
            front.recording.clone()
        })
        .collect()
}

/// For the frame-rate line.
pub(crate) fn line(frames: f64) {
    if !wanted() || !on() {
        return;
    }
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Relaxed) as f64 / frames).collect();
    tracing::info!(
        "list calls translated by threads of ours per frame (VICTORY_THIN): {:.0} in {:.1} ms (all threads), {:.1} lists, {:.1} pieces; left in the middle {:.2}; bake draws translated at the call {:.2} ({:.0} since the last line), the title waited {:.2} ms a frame before them (VICTORY_THIN_BAKE={})",
        s[0],
        s[1] / 1000.0,
        s[2],
        CHUNKS.swap(0, Relaxed) as f64 / frames,
        s[3],
        s[4],
        s[4] * frames,
        s[5] / 1000.0,
        u8::from(crate::draw::thin_bake())
    );
    if waiter_translates() {
        let (n, us) = (HELPED[0].swap(0, Relaxed), HELPED[1].swap(0, Relaxed));
        tracing::info!(
            "recordings a title's thread translated itself before it would wait for them, per frame: {:.2} in {:.2} ms (VICTORY_WAITER_TRANSLATES=1)",
            n as f64 / frames,
            us as f64 / 1000.0 / frames
        );
    }
    if descriptor_gate() {
        let parks = PARKS.swap(0, Relaxed);
        tracing::info!(parks, "thin recordings deferred since the last frame-rate report");
    }
    let backs = held(&BACKS).len();
    sized::line(frames, &super::idle_classes(), backs, super::cuts());
    crate::draw::cull_scan_line(frames);
}

#[inline]
fn front<'a>(this: This) -> &'a mut Front {
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time.
    unsafe { &mut (*this.cast_mut().cast::<List>()).thin }
}

/// Lets a host API record at the current position of the title's open list.
/// The caller is the sole writer of this list until its API call returns.
/// Only preceding chunks of this recording have to finish translation.
pub(crate) fn for_external(this: This) -> Option<This> {
    for_external_with(this, waiter_translates())
}

/// [`for_external`] with `VICTORY_WAITER_TRANSLATES` `helps` ([`Recording::help_if`]).
fn for_external_with(this: This, helps: bool) -> Option<This> {
    if this.is_null() {
        return None;
    }
    if super::host_list(this).is_some() {
        return Some(this);
    }
    let front = front(this);
    if front.closed {
        return None;
    }
    front.hand_over();
    let recording = front.recording.as_ref()?;
    recording.help_if(helps);
    let mut inner = held(&recording.inner);
    if inner.scheduled {
        // Diagnostics: the wait is named so in a timeline's chains, and how
        // much of the list was still to translate when it began (pieces
        // handed over and not translated, and those translated).
        let _span = crate::timeline::span("ours: the FSR pass waits for the list's earlier calls to be translated");
        #[cfg(feature = "diagnostics")]
        crate::timeline::noted("ours: the FSR pass waited for pieces (left, translated)", inner.handed - inner.translated, inner.translated);
        recording.waiting_for_back.store(true, Release);
        if descriptor_gate() {
            WORK.notify_all();
        }
        inner = recording.moved.wait_while(inner, |i| i.scheduled).unwrap_or_else(|e| e.into_inner());
        recording.waiting_for_back.store(false, Release);
    }
    (inner.back != 0).then_some(inner.back as This)
}

/// An argument as a word.
trait Word: Copy {
    fn word(self) -> u64;
    fn unword(w: u64) -> Self;
}
macro_rules! words {
    ($($t:ty),*) => { $(impl Word for $t {
        #[inline]
        fn word(self) -> u64 { self as u64 }
        #[inline]
        fn unword(w: u64) -> Self { w as $t }
    })* };
}
words!(u8, u32, i32, u64, This);
impl Word for f32 {
    #[inline]
    fn word(self) -> u64 {
        u64::from(self.to_bits())
    }
    #[inline]
    fn unword(w: u64) -> Self {
        f32::from_bits(w as u32)
    }
}

/// The methods whose arguments are all plain values: the one the title calls,
/// and the call made of it later.
macro_rules! plain {
    ($($op:ident $name:ident = $was:path, ($($a:ident: $t:ty),*);)*) => {
        #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
        #[repr(u64)]
        enum Plain { $($op),* , END }
        $(extern "system" fn $name(this: This $(, $a: $t)*) {
            front(this).put(Plain::$op as u64, &[$(Word::word($a)),*]);
        })*
        /// Whether `op` was one of them; done on `list`.
        #[inline]
        fn run_plain(op: u64, list: This, w: &[u64]) -> bool {
            match op {
                $(n if n == Plain::$op as u64 => {
                    let mut words = w.iter();
                    $(let $a: $t = Word::unword(words.next().copied().unwrap_or(0));)*
                    let _ = words;
                    $was(list $(, $a)*);
                })*
                _ => return false,
            }
            true
        }
    };
}

plain! {
    TOPOLOGY topology = state::topology, (v: u32);
    STENCIL_REF stencil_ref = state::stencil_ref, (v: u32);
    DEPTH_BOUNDS depth_bounds = state::depth_bounds, (min: f32, max: f32);
    COMPUTE_TABLE compute_table = state::compute_table, (slot: u32, handle: u64);
    GRAPHICS_TABLE graphics_table = state::graphics_table, (slot: u32, handle: u64);
    COMPUTE_CONSTANT compute_constant = state::compute_constant, (slot: u32, value: u32, offset: u32);
    GRAPHICS_CONSTANT graphics_constant = state::graphics_constant, (slot: u32, value: u32, offset: u32);
    COMPUTE_VIEW compute_view = state::compute_view, (slot: u32, address: u64);
    GRAPHICS_VIEW graphics_view = state::graphics_view, (slot: u32, address: u64);
    SET_PIPELINE put_pipeline = super::set_pipeline, (pipeline: This);
    DRAW draw = state::draw, (vertices: u32, instances: u32, first: u32, first_instance: u32);
    DRAW_INDEXED draw_indexed = state::draw_indexed, (indices: u32, instances: u32, first: u32, base: i32, first_instance: u32);
    DISPATCH dispatch = state::dispatch, (x: u32, y: u32, z: u32);
    DISPATCH_X dispatch_x = super::dispatch_x, (x: u32, y: u32, z: u32, flags: u32);
    DISPATCH_MESH dispatch_mesh = state::dispatch_mesh, (x: u32, y: u32, z: u32);
    DISPATCH_MESH_X dispatch_mesh_x = state::dispatch_mesh_x, (x: u32, flags: u64, indirect: u64, payload: u64);
    COPY_BUFFER copy_buffer_region = super::copy_buffer_region, (dst: This, dst_offset: u64, src: This, src_offset: u64, len: u64);
    COPY_RESOURCE copy_resource = super::copy_resource, (dst: This, src: This);
    COPY_RESOURCE_X copy_resource_x = super::copy_resource_x, (dst: This, src: This, flags: u32);
    COPY_MEMORY copy_memory = super::copy_memory, (dst: u64, src: u64, len: u64, flags: u32);
    RESOLVE resolve = super::resolve, (dst: This, dst_sub: u32, src: This, src_sub: u32, format: u32);
    RESOLVE_QUERIES resolve_queries = super::resolve_queries, (heap: This, kind: u32, first: u32, count: u32, buffer: This, offset: u64);
    EXECUTE_INDIRECT execute_indirect = super::execute_indirect, (signature: This, max: u32, arguments: This, offset: u64, count: This, count_offset: u64);
    WRITE32 write32 = super::write32, (address: u64, value: u32, flush: u32, flags: u32);
    WRITE64 write64 = super::write64, (address: u64, value: u64, flush: u32, flags: u32);
    WAIT_VALUE wait_value = super::wait_value, (address: u64, comparison: u32, reference: u64, mask: u32, flags: u32);
    WAIT_VALUE64 wait_value64 = super::wait_value64, (address: u64, comparison: u32, reference: u64);
    SYNC sync = super::sync, (flags: u32, control: u32, address: u64, size: u64);
    QUAD_MASK quad_mask = super::quad_mask, (mask: u64);
}

const fn after(n: u64) -> u64 {
    Plain::END as u64 + n
}
const RESET: u64 = after(0);
const CLOSE: u64 = after(1);
const UPLOAD: u64 = after(2);
const BARRIER: u64 = after(3);
const BARRIER_GROUPS: u64 = after(4);
const VIEWPORTS: u64 = after(5);
const SCISSORS: u64 = after(6);
const BLEND_FACTOR: u64 = after(7);
const HEAPS: u64 = after(8);
const COMPUTE_CONSTANTS: u64 = after(9);
const GRAPHICS_CONSTANTS: u64 = after(10);
const INDEX_BUFFER: u64 = after(11);
const VERTEX_BUFFERS: u64 = after(12);
const TARGETS: u64 = after(13);
const CLEAR_RTV: u64 = after(14);
const CLEAR_DSV: u64 = after(15);
const COPY_TEXTURE: u64 = after(16);
/// A hardware ray-tracing structure operation (`VICTORY_HWRT=1`): one word, a
/// boxed [`crate::hwrt::HwRtOp`] (Leslie-d-a/VIctory-NVIDIA-HWRT 61e389e0,
/// after dakisback2/VIctory-Nvidia-Linux ecc49d5b).
const HWRT: u64 = after(17);
/// Diagnostics (`VICTORY_CARD_MARKS=1`): one word, the title's render phase
/// the calls after it were made in ([`Front::phase_word`]); it records
/// nothing.
#[cfg(feature = "diagnostics")]
const PHASE: u64 = after(18);

/// Appends a hardware ray-tracing structure operation to the stream.
pub(super) fn record_hwrt(this: This, op: crate::hwrt::HwRtOp) {
    let f = front(this);
    if f.closed || f.recording.is_none() {
        return;
    }
    f.put(HWRT, &[Box::into_raw(Box::new(op)) as u64]);
}

/// Drops the boxed operations of a stream that will not be translated.
fn drop_untranslated_hwrt(stream: &[u64]) {
    let mut i = 0;
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        if op == HWRT && len >= 1 && i + 1 < stream.len() {
            // SAFETY: boxed by `record_hwrt` and never taken by `translate`.
            drop(unsafe { Box::from_raw(stream[i + 1] as *mut crate::hwrt::HwRtOp) });
        }
        i += 1 + len;
    }
}

/// The bytes of `count` things at `items` (none if null).
fn bytes_of<'a, T>(items: *const T, count: usize) -> &'a [u8] {
    if items.is_null() || count == 0 {
        return &[];
    }
    // SAFETY: the title passes `count` items.
    unsafe { std::slice::from_raw_parts(items.cast(), count * size_of::<T>()) }
}

/// Where the things are in a stream (null for none).
fn at<T>(w: &[u64], from: usize, count: usize) -> *const T {
    if count == 0 || from >= w.len() { std::ptr::null() } else { w[from..].as_ptr().cast() }
}

/// [`at`] where an empty array is not null.
fn at_or<T>(w: &[u64], from: usize) -> *const T {
    // SAFETY: at most one past the end.
    unsafe { w.as_ptr().add(from.min(w.len())).cast() }
}

/// A view's record as it is now (zeros for no view), so that its slot may be
/// written again: the copy stands for the handle.
fn record(handle: u64) -> [u64; RECORD] {
    let mut words = [0u64; RECORD];
    if handle != 0 {
        // SAFETY: a descriptor slot the title passes (they are larger).
        unsafe {
            std::ptr::copy_nonoverlapping(handle as *const u8, words.as_mut_ptr().cast(), size_of::<RtvRecord>())
        };
    }
    words
}
const RECORD: usize = size_of::<RtvRecord>().div_ceil(8);

extern "system" fn set_pipeline(this: This, pipeline: This) {
    // Before it is written down: the bind is the first call translated at
    // the call, or the first written down again ([`bakes`]).
    front(this).bind(pipeline);
    put_pipeline(this, pipeline);
}
extern "system" fn list_close(this: This) -> HRESULT {
    front(this).close();
    S_OK
}
extern "system" fn list_reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the title passes one of our lists.
    let kind = unsafe { (*this.cast::<List>()).kind };
    front(this).begin(kind, pipeline);
    S_OK
}
extern "system" fn list_reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
    list_reset(this, allocator, pipeline)
}
extern "system" fn allocate_upload(this: This, size: u64, alignment: u64) -> *mut u8 {
    let align = usize::try_from(alignment).unwrap_or(0).max(16);
    let Some(len) = usize::try_from(size).ok().and_then(|s| s.checked_add(align)) else {
        return std::ptr::null_mut();
    };
    if this.is_null() || !align.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let front = front(this);
    if front.closed || front.recording.is_none() {
        return std::ptr::null_mut();
    }
    let Some(mut block) = Upload::new(len) else {
        return std::ptr::null_mut();
    };
    let start = block.start();
    // SAFETY: the offset is below `align`, so `size` bytes fit after it.
    let place = unsafe { start.add(start.align_offset(align)) };
    front.put(UPLOAD, &[Box::into_raw(Box::new(block)) as u64]);
    place
}
extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    if !barriers.is_null() {
        front(this).put_with(BARRIER, &[u64::from(count)], &[bytes_of(barriers, count as usize)]);
    }
    0
}
extern "system" fn barrier_groups(this: This, count: u32, _groups: *const u8) {
    // Diagnostics: what the groups ask for, counted here, where the title's
    // structures are still there (`VICTORY_BARRIER_GROUPS_LOG`).
    #[cfg(feature = "diagnostics")]
    if count > 0 {
        super::count_groups(count, _groups);
    }
    // Narrowed (`VICTORY_NARROW_BARRIERS`): read here, where the title's
    // structures still stand, and taped as what the call waits for.
    if count > 0 && crate::host::place::narrow_groups() {
        front(this).put(BARRIER_GROUPS, &[super::groups_wait(count, _groups).word()]);
        return;
    }
    front(this).put(BARRIER_GROUPS, &[u64::from(count)]);
}
extern "system" fn viewports(this: This, count: u32, items: *const D3D12_VIEWPORT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(VIEWPORTS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn scissors(this: This, count: u32, items: *const RECT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(SCISSORS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
    let given = !factor.is_null();
    front(this).put_with(BLEND_FACTOR, &[u64::from(given)], &[bytes_of(factor, usize::from(given))]);
}
extern "system" fn heaps(this: This, count: u32, items: *const This) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(HEAPS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
fn constants(this: This, op: u64, slot: u32, count: u32, values: *const u32, offset: u32) {
    let count = if values.is_null() { 0 } else { count };
    front(this).put_with(
        op,
        &[u64::from(slot) | u64::from(offset) << 32, u64::from(count)],
        &[bytes_of(values, count as usize)],
    );
}
extern "system" fn compute_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, COMPUTE_CONSTANTS, slot, count, values, offset);
}
extern "system" fn graphics_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, GRAPHICS_CONSTANTS, slot, count, values, offset);
}
extern "system" fn index_buffer(this: This, view: *const IndexView) {
    let given = !view.is_null();
    front(this).put_with(INDEX_BUFFER, &[u64::from(given)], &[bytes_of(view, usize::from(given))]);
}
extern "system" fn vertex_buffers(this: This, start: u32, count: u32, views: *const VertexView) {
    let given = !views.is_null();
    front(this).put_with(
        VERTEX_BUFFERS,
        &[u64::from(start) | u64::from(count) << 32, u64::from(given)],
        &[bytes_of(views, count as usize)],
    );
}
extern "system" fn targets(this: This, count: u32, handles: *const u64, one_range: i32, depth: *const u64) {
    let count = if handles.is_null() { 0 } else { (count as usize).min(8) };
    // SAFETY: the title passes a handle or null.
    let depth = unsafe { depth.as_ref() }.copied().unwrap_or(0);
    let mut records = [0u64; RECORD * 9];
    let mut present = 0u64;
    for i in 0..count {
        // SAFETY: the title passes `count` handles, or the first of a range
        // of views of 128 bytes.
        let handle = unsafe { if one_range != 0 { *handles + 128 * i as u64 } else { *handles.add(i) } };
        present |= u64::from(handle != 0) << i;
        records[i * RECORD..(i + 1) * RECORD].copy_from_slice(&record(handle));
    }
    records[count * RECORD..(count + 1) * RECORD].copy_from_slice(&record(depth));
    let records = &records[..(count + 1) * RECORD];
    front(this).put_with(
        TARGETS,
        &[count as u64, present, u64::from(depth != 0)],
        &[bytes_of(records.as_ptr(), records.len())],
    );
}
extern "system" fn clear_rtv(this: This, handle: u64, color: *const [f32; 4], count: u32, rects: *const Rect) {
    if handle == 0 || color.is_null() {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_RTV,
        &[u64::from(count)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(color, 1), bytes_of(rects, count as usize)],
    );
}
extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    if handle == 0 {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_DSV,
        &[u64::from(count), u64::from(flags) | u64::from(stencil) << 32, Word::word(depth)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(rects, count as usize)],
    );
}
extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    if dst.is_null() || src.is_null() {
        return;
    }
    let boxed = !source_box.is_null();
    front(this).put_with(
        COPY_TEXTURE,
        &[u64::from(x) | u64::from(y) << 32, u64::from(z) | u64::from(boxed) << 32],
        &[bytes_of(dst, 1), bytes_of(src, 1), bytes_of(source_box, usize::from(boxed))],
    );
}
#[allow(clippy::too_many_arguments)] // the method's own arguments
extern "system" fn copy_texture_region_x(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
    _flags: u32,
) {
    copy_texture_region(this, dst, x, y, z, src, source_box);
}

/// Makes the calls of a stream on `list`: how many, and whether the last one
/// closed it. Once `left` says so only what must not be lost is done.
fn translate(list: This, stream: &[u64], left: impl Fn() -> bool) -> (u64, bool) {
    let (mut i, mut calls, mut closed) = (0, 0, false);
    let mut skip = left();
    // (The phase of this thread's own, put back at the end.)
    #[cfg(feature = "diagnostics")]
    let phase_before = crate::host::rtstamps::phase();
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        let w = &stream[i + 1..i + 1 + len];
        i += 1 + len;
        #[cfg(feature = "diagnostics")]
        if op == PHASE {
            // (Its words are in those handed over, as they are here.)
            // SAFETY: a list of ours, which this thread alone translates into.
            unsafe { (*list.cast_mut().cast::<List>()).recorded += 1 + len as u32 };
            crate::host::rtstamps::title_phase(w[0] as u32);
            continue;
        }
        calls += 1;
        // SAFETY: a list of ours, which this thread alone translates into.
        unsafe { (*list.cast_mut().cast::<List>()).recorded += 1 + len as u32 };
        if calls % 64 == 0 {
            skip = left();
        }
        if op == UPLOAD {
            // SAFETY: made by `allocate_upload`, named once.
            let block = *unsafe { Box::from_raw(w[0] as *mut Upload) };
            // SAFETY: a list of ours.
            let uploads = unsafe { &(*list.cast::<List>()).uploads };
            held(uploads).push(block);
            continue;
        }
        if op == HWRT {
            // SAFETY: boxed by `record_hwrt`, taken once.
            let hw = *unsafe { Box::from_raw(w[0] as *mut crate::hwrt::HwRtOp) };
            if !skip {
                super::with_state(list, |host, state| crate::hwrt::execute_op(host, state, hw));
            }
            continue;
        }
        if skip && op != CLOSE && op != RESET {
            continue;
        }
        if run_plain(op, list, w) {
            continue;
        }
        let n = w.first().map_or(0, |&n| n as usize);
        match op {
            RESET => {
                // (Only whether there is an allocator is looked at.)
                let allocator: This = std::ptr::NonNull::<u64>::dangling().as_ptr().cast_const().cast();
                super::reset(list, allocator, w[0] as This);
            }
            CLOSE => {
                super::close(list);
                closed = true;
            }
            BARRIER => {
                super::barrier(list, n as u32, at_or(w, 1));
            }
            BARRIER_GROUPS => match super::GroupsWait::from_word(w[0]) {
                Some(wait) => super::wait_groups(list, wait),
                None => super::barrier_groups(list, n as u32, std::ptr::null()),
            },
            VIEWPORTS => state::viewports(list, n as u32, at(w, 1, n)),
            SCISSORS => state::scissors(list, n as u32, at(w, 1, n)),
            BLEND_FACTOR => state::blend_factor(list, at(w, 1, n)),
            HEAPS => state::heaps(list, n as u32, at(w, 1, n)),
            COMPUTE_CONSTANTS => {
                state::compute_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
            }
            GRAPHICS_CONSTANTS => {
                state::graphics_constants(list, w[0] as u32, w[1] as u32, at(w, 2, w[1] as usize), (w[0] >> 32) as u32)
            }
            INDEX_BUFFER => state::index_buffer(list, at(w, 1, n)),
            VERTEX_BUFFERS => {
                let views = if w[1] != 0 { at_or(w, 2) } else { std::ptr::null() };
                state::vertex_buffers(list, w[0] as u32, (w[0] >> 32) as u32, views);
            }
            TARGETS => {
                let mut handles = [0u64; 8];
                let place = |k: usize| w[3 + k * RECORD..].as_ptr() as u64;
                for (k, h) in handles.iter_mut().enumerate().take(n) {
                    if w[1] >> k & 1 != 0 {
                        *h = place(k);
                    }
                }
                let depth = if w[2] != 0 { place(n) } else { 0 };
                state::targets(list, n as u32, handles.as_ptr(), 0, &depth);
            }
            CLEAR_RTV => {
                super::clear_rtv(
                    list,
                    w[1..].as_ptr() as u64,
                    at_or(w, 1 + RECORD),
                    n as u32,
                    at(w, 1 + RECORD + 2, n),
                );
            }
            CLEAR_DSV => {
                super::clear_dsv(
                    list,
                    w[3..].as_ptr() as u64,
                    w[1] as u32,
                    Word::unword(w[2]),
                    (w[1] >> 32) as u8,
                    n as u32,
                    at(w, 3 + RECORD, n),
                );
            }
            COPY_TEXTURE => {
                let step = size_of::<CopyLocation>().div_ceil(8);
                let boxed = (w[1] >> 32) as usize;
                super::copy_texture_region(
                    list,
                    at_or(w, 2),
                    w[0] as u32,
                    (w[0] >> 32) as u32,
                    w[1] as u32,
                    at_or(w, 2 + step),
                    at(w, 2 + 2 * step, boxed),
                );
            }
            _ => {}
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::host::rtstamps::title_phase(phase_before);
    (calls, closed)
}

/// The table of a list whose calls are written down: that of the others with
/// the methods that record replaced (slots as in [`super::METHODS`]).
pub(super) const fn table(newer: bool) -> [*const (); 160] {
    let mut f = super::list_table(newer);
    let mut i = 0;
    while i < MINE.len() {
        let (slot, method) = MINE[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    if newer {
        f[142] = quad_mask as *const ();
        f[146] = barrier_groups as *const ();
        f[148] = allocate_upload as *const ();
    }
    f
}

const MINE: [(usize, *const ()); 50] = [
    (9, list_close as *const ()),
    (10, list_reset as *const ()),
    (12, draw as *const ()),
    (13, draw_indexed as *const ()),
    (14, dispatch as *const ()),
    (15, copy_buffer_region as *const ()),
    (16, copy_texture_region as *const ()),
    (17, copy_resource as *const ()),
    (19, resolve as *const ()),
    (20, topology as *const ()),
    (21, viewports as *const ()),
    (22, scissors as *const ()),
    (23, blend_factor as *const ()),
    (24, stencil_ref as *const ()),
    (25, set_pipeline as *const ()),
    (26, barrier as *const ()),
    (30, resolve_queries as *const ()),
    (32, heaps as *const ()),
    (35, compute_table as *const ()),
    (36, graphics_table as *const ()),
    (37, compute_constant as *const ()),
    (38, graphics_constant as *const ()),
    (39, compute_constants as *const ()),
    (40, graphics_constants as *const ()),
    (41, compute_view as *const ()),
    (42, graphics_view as *const ()),
    (43, compute_view as *const ()),
    (44, graphics_view as *const ()),
    (45, compute_view as *const ()),
    (46, graphics_view as *const ()),
    (47, index_buffer as *const ()),
    (48, vertex_buffers as *const ()),
    (50, targets as *const ()),
    (51, clear_dsv as *const ()),
    (52, clear_rtv as *const ()),
    (59, execute_indirect as *const ()),
    (60, copy_memory as *const ()),
    (68, depth_bounds as *const ()),
    (69, write32 as *const ()),
    (70, write64 as *const ()),
    (71, wait_value as *const ()),
    (72, wait_value64 as *const ()),
    (78, dispatch_x as *const ()),
    (83, copy_texture_region_x as *const ()),
    (84, copy_resource_x as *const ()),
    (98, dispatch_mesh_x as *const ()),
    (127, dispatch_mesh as *const ()),
    (129, sync as *const ()),
    (130, sync as *const ()),
    (137, list_reset_x as *const ()),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests that use [`READY`], one at a time.
    static QUEUE_TESTS: Mutex<()> = Mutex::new(());

    /// Every method of the tables that records is written down too: what is
    /// left in both tables alike records nothing.
    #[test]
    fn every_recording_method_is_written_down() {
        const NOTHING: [usize; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 28, 29, 33, 34, 73, 99, 124];
        let mine: Vec<usize> = MINE.iter().map(|m| m.0).collect();
        for (slot, _) in METHODS.iter().chain(MORE_METHODS.iter()) {
            assert!(mine.contains(slot) != NOTHING.contains(slot), "slot {slot}");
        }
        for &slot in &mine {
            assert!(
                METHODS.iter().chain(MORE_METHODS.iter()).any(|m| m.0 == slot),
                "slot {slot} is written down and not there"
            );
        }
    }

    /// Arguments come out of a stream as they went in.
    #[test]
    fn a_stream_gives_back_what_was_written() {
        let mut f = Front::default();
        f.recording = Some(Arc::new(Recording::new(0)));
        f.put(Plain::DRAW_INDEXED as u64, &[3, 1, 0, Word::word(-7i32), 5]);
        let viewport = [1.0f32, 2.0, 3.0, 4.0, 0.0, 1.0];
        f.put_with(VIEWPORTS, &[1], &[bytes_of(viewport.as_ptr(), 6)]);
        f.put_with(COMPUTE_CONSTANTS, &[4 | 2 << 32, 3], &[bytes_of([7u32, 8, 9].as_ptr(), 3)]);
        let s = std::mem::take(&mut f.words);
        assert_eq!((s[0] & 0xffff, s[0] >> 16), (Plain::DRAW_INDEXED as u64, 5));
        assert_eq!(<i32 as Word>::unword(s[4]), -7);
        let w = &s[6..];
        assert_eq!((w[0] & 0xffff, w[0] >> 16, w[1]), (VIEWPORTS, 4, 1));
        // SAFETY: what was written just now.
        assert_eq!(unsafe { *at::<[f32; 6]>(&w[1..], 1, 1) }, viewport);
        let w = &w[5..];
        assert_eq!((w[0] & 0xffff, w[0] >> 16), (COMPUTE_CONSTANTS, 4));
        // SAFETY: as above.
        assert_eq!(unsafe { *at::<[u32; 3]>(&w[1..], 2, 3) }, [7, 8, 9]);
        assert!(at::<u32>(&w[1..], 2, 0).is_null());
    }

    /// The title's render phase is written down ahead of the first call of a
    /// stream and of each call made in another phase than the one before,
    /// and comes out of the stream as it went in.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn the_phase_goes_into_the_stream_where_it_changes() {
        let mut f = Front::default();
        f.recording = Some(Arc::new(Recording::new(0)));
        f.note_phase(21);
        f.put(Plain::DRAW as u64, &[3, 1, 0, 0]);
        f.note_phase(21);
        f.put(Plain::DRAW as u64, &[6, 1, 0, 0]);
        f.note_phase(35);
        f.put(Plain::DISPATCH as u64, &[1, 1, 1]);
        let s = std::mem::take(&mut f.words);
        let ops: Vec<(u64, Vec<u64>)> = {
            let mut i = 0;
            let mut ops = Vec::new();
            while i < s.len() {
                let (op, len) = (s[i] & 0xffff, (s[i] >> 16) as usize);
                ops.push((op, s[i + 1..i + 1 + len].to_vec()));
                i += 1 + len;
            }
            ops
        };
        let names: Vec<u64> = ops.iter().map(|o| o.0).collect();
        assert_eq!(names, [PHASE, Plain::DRAW as u64, Plain::DRAW as u64, PHASE, Plain::DISPATCH as u64]);
        assert_eq!((ops[0].1.as_slice(), ops[3].1.as_slice()), (&[21][..], &[35][..]));
        // A new stream names its phase again, the same one too.
        f.phase = None;
        f.note_phase(35);
        assert_eq!(f.words, [PHASE | 1 << 16, 35]);
    }

    /// A view's record is the one at the call, also if its slot is written
    /// again right after.
    #[test]
    fn a_target_is_the_one_at_the_call() {
        let mut slot = [0x5256_5476u64, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let kept = record(slot.as_ptr() as u64);
        slot[1] = 99;
        assert_eq!(slot[1], 99);
        assert_eq!(kept[1], 2);
        assert_eq!(record(0), [0; RECORD]);
    }

    #[test]
    fn a_queue_head_can_pass_speculative_recordings_under_descriptor_pressure() {
        let older = Arc::new(Recording::new(0));
        let head = Arc::new(Recording::new(0));
        let mut work = WorkQueue::default();
        work.parked.extend([older.clone(), head.clone()]);
        assert!(work.take(true).is_none());
        head.prefer();
        if descriptor_gate() {
            assert!(Arc::ptr_eq(&work.take(true).unwrap(), &head));
            assert!(work.take(true).is_none());
        } else {
            assert!(work.take(true).is_none());
        }
        assert!(Arc::ptr_eq(&work.take(false).unwrap(), &older));
    }

    /// A recording the threads of ours have not taken yet: handed over as a
    /// title's thread hands it over ([`Front::hand_over`]), and so put in
    /// [`READY`] (the threads of ours are not started in tests).
    fn handed_over(words: &[u64]) -> (Front, Arc<Recording>) {
        let mut f = Front::default();
        let recording = Arc::new(Recording::new(0));
        f.recording = Some(recording.clone());
        f.words.extend_from_slice(words);
        f.hand_over();
        (f, recording)
    }

    /// The waiter takes its own recording out of the queue, and only its own:
    /// the others' stay where they were, in their order. One that is not in
    /// the queue (a thread of ours has it) is left alone; so is everything
    /// with the switch off.
    #[test]
    fn a_waiter_takes_only_its_own_recording_out_of_the_queue() {
        let _serial = held(&QUEUE_TESTS);
        held(&READY).ready.clear();
        let (_a, before) = handed_over(&[1]);
        let (_b, mine) = handed_over(&[2]);
        let (_c, after) = handed_over(&[3]);
        assert!(held(&mine.inner).scheduled);
        // Off: nothing moves, and it says it did nothing.
        assert!(!mine.help_if(false));
        assert_eq!(held(&READY).ready.len(), 3);
        let taken = mine.taken_from_ready().expect("it was in the queue");
        assert!(Arc::ptr_eq(&taken, &mine));
        {
            let work = held(&READY);
            assert_eq!(work.ready.len(), 2);
            assert!(Arc::ptr_eq(&work.ready[0], &before));
            assert!(Arc::ptr_eq(&work.ready[1], &after));
        }
        // Taken by a thread of ours (out of the queue, still scheduled):
        // not taken again.
        assert!(mine.taken_from_ready().is_none());
        assert!(!mine.help_if(true));
        assert!(held(&mine.inner).scheduled);
        held(&READY).ready.clear();
    }

    /// What the waiter translates itself ends as a thread of ours would
    /// leave it: every piece translated, in order, not scheduled any more,
    /// so that the wait behind it ([`for_external`], [`Recording::caught_up`])
    /// returns at once. A second piece handed over after that is scheduled
    /// again and taken again: the first help left no state behind that
    /// would keep the next one in the queue or out of it.
    #[test]
    fn a_waiter_translates_its_own_pieces_and_a_later_piece_is_scheduled_again() {
        let _serial = held(&QUEUE_TESTS);
        held(&READY).ready.clear();
        // (A list that would be closed only: its pieces are words no
        // translation knows, as `translate` leaves them, on a list of ours.)
        let (mut f, mine) = handed_over(&[u64::from(u16::MAX)]);
        // (Its list of ours, with no host list: nothing goes to a device.)
        let back = Box::into_raw(super::super::boxed(0, std::ptr::null(), true, None));
        held(&mine.inner).back = back as usize;
        f.words.push(u64::from(u16::MAX));
        f.hand_over();
        assert_eq!(held(&mine.inner).handed, 2);
        assert_eq!(held(&READY).ready.len(), 1, "a scheduled recording is in the queue once");
        assert!(mine.help_if(true));
        {
            let inner = held(&mine.inner);
            assert_eq!((inner.translated, inner.scheduled), (2, false));
            assert!(inner.chunks.is_empty());
            assert_eq!(inner.back, back as usize);
        }
        assert!(held(&READY).ready.is_empty());
        // The second event: more of the same list, after the first help.
        f.words.push(u64::from(u16::MAX));
        f.hand_over();
        assert!(held(&mine.inner).scheduled);
        assert_eq!(held(&READY).ready.len(), 1);
        assert!(mine.help_if(true));
        let inner = held(&mine.inner);
        assert_eq!((inner.handed, inner.translated, inner.scheduled), (3, 3, false));
        drop(inner);
        assert!(held(&READY).ready.is_empty());
    }

    /// The FidelityFX pass's way in ([`for_external`]): with the switch on
    /// the title's thread does not wait for a thread of ours when none has
    /// taken its list (none runs in tests: without the switch it would wait
    /// for good). It gets the list of ours, and the list's next piece goes
    /// to the queue as before. Bounded: a call that does not return within
    /// 10 s fails the test. The switch is off unless asked for.
    #[test]
    fn the_upscaler_pass_does_not_wait_for_a_thread_of_ours_that_has_not_taken_its_list() {
        let _serial = held(&QUEUE_TESTS);
        held(&READY).ready.clear();
        assert!(!waiter_translates(), "off unless VICTORY_WAITER_TRANSLATES=1");
        let title: &'static mut List = Box::leak(super::super::boxed(0, std::ptr::null(), true, None));
        let back = Box::into_raw(super::super::boxed(0, std::ptr::null(), true, None)) as usize;
        let recording = Arc::new(Recording::new(0));
        held(&recording.inner).back = back;
        title.thin.recording = Some(recording.clone());
        title.thin.words.push(u64::from(u16::MAX));
        let this = std::ptr::from_mut(&mut *title) as usize;
        let (said, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let got = for_external_with(this as This, true).map(|l| l as usize);
            let _ = said.send(got);
        });
        let got = heard.recv_timeout(std::time::Duration::from_secs(10));
        assert_eq!(got, Ok(Some(back)), "for_external returned the list of ours, without a thread of ours");
        {
            let inner = held(&recording.inner);
            assert_eq!((inner.handed, inner.translated, inner.scheduled), (1, 1, false));
        }
        assert!(held(&READY).ready.is_empty());
        // The second event: the title records on after the pass, and its
        // next piece is handed over to the threads of ours as before.
        title.thin.words.push(u64::from(u16::MAX));
        title.thin.hand_over();
        assert!(held(&recording.inner).scheduled);
        assert_eq!(held(&READY).ready.len(), 1);
        held(&READY).ready.clear();
    }

    #[test]
    fn a_waiting_host_call_or_abandoned_recording_can_leave_the_parked_queue() {
        let external = Arc::new(Recording::new(0));
        let abandoned = Arc::new(Recording::new(0));
        let mut work = WorkQueue::default();
        work.parked.extend([external.clone(), abandoned.clone()]);
        assert!(work.take(true).is_none());
        external.waiting_for_back.store(true, Release);
        assert!(Arc::ptr_eq(&work.take(true).unwrap(), &external));
        assert!(work.take(true).is_none());
        abandoned.abandoned.store(true, Release);
        assert!(Arc::ptr_eq(&work.take(true).unwrap(), &abandoned));
    }
}
