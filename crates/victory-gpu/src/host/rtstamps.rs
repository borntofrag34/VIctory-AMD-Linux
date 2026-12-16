//! Diagnostics: how long the card works on each compute dispatch, by its own
//! timestamps (`VICTORY_RT_STAMPS=1`, diagnostics builds; for the ray-tracing port
//! (`crate::port_rt`)). A timestamp goes in front of and behind every
//! dispatch the title records (direct and indirect), and the pair is read
//! back some frames later. The sums are kept by pipeline and by kind: a stage
//! of the ray-tracing structure builder, a program that walks the structures
//! (it reads title memory by address), and the others.
//!
//! What a pair measures: from the moment the work ahead of the first stamp
//! was done to the moment the dispatch's was. Work of other queues that runs
//! at the same time is in it; a dispatch that overlaps the one ahead of it is
//! counted from the end of that one. Sums of many dispatches are the card's
//! time on them to within that.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;

use super::Host;

/// Pairs of stamps in the ring: they are read long before they come round.
const PAIRS: usize = 1 << 17;

/// What kind of dispatch a pair is of.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Kind {
    /// A stage of the structure builder.
    Builder,
    /// A program that reads title memory by address (walks the structures).
    Walks,
    /// Any other compute dispatch.
    Other,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Builder => "the structure builder",
            Kind::Walks => "programs that walk the structures",
            Kind::Other => "other dispatches",
        }
    }
}

struct Ring {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    /// The mapping of `back`: two tick counts a pair.
    data: usize,
    ticks_per_ms: f64,
}

// SAFETY: free-threaded objects, and a mapping read and cleared behind a lock.
unsafe impl Send for Ring {}
// SAFETY: as above.
unsafe impl Sync for Ring {}

static RING: std::sync::OnceLock<Option<Ring>> = std::sync::OnceLock::new();
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A pair of stamps asked for and not read yet.
struct Pending {
    pair: usize,
    kind: Kind,
    /// The pipeline (its state object's address) and its name.
    pso: usize,
    frame: u64,
}

#[derive(Default)]
struct Sums {
    pending: Vec<Pending>,
    names: HashMap<usize, String>,
    /// By kind: dispatches, ticks.
    kinds: HashMap<Kind, (u64, u64)>,
    /// By pipeline: its kind, dispatches, ticks.
    pipelines: HashMap<usize, (Kind, u64, u64)>,
    /// Pairs never written (their list did not run).
    lost: u64,
}

static SUMS: Mutex<Option<Sums>> = Mutex::new(None);

pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RT_STAMPS").is_some_and(|v| v == "1"))
}

fn ring() -> Option<&'static Ring> {
    RING.get_or_init(|| {
        let host = super::host()?;
        host.make_rt_ring()
            .inspect_err(|e| tracing::warn!(error = %e, "no stamps around dispatches"))
            .ok()
    })
    .as_ref()
}

impl Host {
    fn make_rt_ring(&self) -> windows::core::Result<Ring> {
        // SAFETY: plain object creation; the mapping holds `PAIRS` pairs.
        unsafe {
            let mut heap: Option<ID3D12QueryHeap> = None;
            self.device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: 2 * PAIRS as u32,
                    NodeMask: 0,
                },
                &mut heap,
            )?;
            let heap = heap.ok_or_else(windows::core::Error::empty)?;
            let back = self.read_back_buffer(16 * PAIRS as u64).ok_or_else(windows::core::Error::empty)?;
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data))?;
            std::ptr::write_bytes(data.cast::<u8>(), 0, 16 * PAIRS);
            Ok(Ring {
                heap,
                back,
                data: data as usize,
                ticks_per_ms: self.queue.GetTimestampFrequency()? as f64 / 1000.0,
            })
        }
    }
}

/// The first stamp of a dispatch about to be recorded into `list`; the pair's
/// place, for [`after`].
pub(crate) fn before(list: &ID3D12GraphicsCommandList) -> Option<usize> {
    if !on() {
        return None;
    }
    let ring = ring()?;
    let pair = (NEXT.fetch_add(1, Relaxed) as usize) % PAIRS;
    // SAFETY: an open list; the query is inside the heap.
    unsafe { list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * pair as u32) };
    Some(pair)
}

/// The second stamp of the dispatch just recorded, and its pair read back.
pub(crate) fn after(list: &ID3D12GraphicsCommandList, pair: Option<usize>, kind: Kind, pso: usize, name: &str) {
    let (Some(pair), Some(ring)) = (pair, RING.get().and_then(Option::as_ref)) else {
        return;
    };
    // SAFETY: an open list; queries and destination inside heap and buffer
    // (a read-back buffer is always a copy's destination).
    unsafe {
        list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * pair as u32 + 1);
        list.ResolveQueryData(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * pair as u32, 2, &ring.back, 16 * pair as u64);
    }
    let mut sums = SUMS.lock().unwrap_or_else(|e| e.into_inner());
    let sums = sums.get_or_insert_with(Default::default);
    sums.names.entry(pso).or_insert_with(|| name.to_owned());
    sums.pending.push(Pending {
        pair,
        kind,
        pso,
        frame: crate::frame::current(),
    });
    if sums.pending.len().is_multiple_of(4096) {
        read(ring, sums, crate::frame::current());
    }
}

/// Reads the pairs of frames that have run.
fn read(ring: &Ring, sums: &mut Sums, now: u64) {
    let pending = std::mem::take(&mut sums.pending);
    for p in pending {
        if p.frame + 3 > now {
            sums.pending.push(p);
            continue;
        }
        // SAFETY: inside the mapping; the card writes whole words.
        let (start, end) = unsafe {
            let at = (ring.data as *mut u64).add(2 * p.pair);
            (at.read_volatile(), at.add(1).read_volatile())
        };
        if start == 0 || end == 0 {
            if p.frame + 30 > now {
                sums.pending.push(p);
            } else {
                sums.lost += 1;
            }
            continue;
        }
        // SAFETY: as above.
        unsafe {
            let at = (ring.data as *mut u64).add(2 * p.pair);
            at.write_volatile(0);
            at.add(1).write_volatile(0);
        }
        let took = end.saturating_sub(start);
        let k = sums.kinds.entry(p.kind).or_default();
        *k = (k.0 + 1, k.1 + took);
        let e = sums.pipelines.entry(p.pso).or_insert((p.kind, 0, 0));
        *e = (e.0, e.1 + 1, e.2 + took);
    }
}

/// For the frame-rate line: the sums since the last one, per frame.
pub(crate) fn line(frames: f64) {
    let Some(ring) = RING.get().and_then(Option::as_ref) else {
        return;
    };
    let mut guard = SUMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(sums) = guard.as_mut() else {
        return;
    };
    read(ring, sums, crate::frame::current());
    let ms = |ticks: u64| ticks as f64 / ring.ticks_per_ms / frames;
    let mut kinds: Vec<String> = [Kind::Builder, Kind::Walks, Kind::Other]
        .iter()
        .map(|k| {
            let (n, t) = sums.kinds.get(k).copied().unwrap_or_default();
            format!("{} {:.1} ms in {:.0}", k.name(), ms(t), n as f64 / frames)
        })
        .collect();
    kinds.push(format!("{:.1} pairs not written", sums.lost as f64 / frames));
    tracing::info!("renderer port RT: the card's time on dispatches per frame, by their own stamps (VICTORY_RT_STAMPS=1): {}", kinds.join(", "));
    let mut top: Vec<(usize, (Kind, u64, u64))> = sums.pipelines.drain().collect();
    top.sort_unstable_by_key(|(_, (_, _, t))| std::cmp::Reverse(*t));
    for (pso, (kind, n, t)) in top.into_iter().take(12) {
        let name = sums.names.get(&pso).map_or("?", String::as_str);
        tracing::info!(
            "renderer port RT: dispatches by their own stamps per frame: {:.2} ms in {:.1} ({}) {name}",
            ms(t),
            n as f64 / frames,
            kind.name()
        );
    }
    sums.kinds.clear();
    sums.lost = 0;
}

/// Whether the card's time is marked where the kind of work recorded into a
/// list changes (`VICTORY_CARD_MARKS=1`, diagnostics builds), larp's way
/// (`LARP_CARD_TIMES`, larp-gpu's `cardzones.rs`): a timestamp at the start
/// of each of the title's host lists, one wherever the work recorded into it
/// becomes another kind (draws or dispatches of another pipeline, a build of
/// the structures), and one at its close; nothing waits for them. Each
/// stretch between two goes to the kind that began it, so a run of draws of
/// one pipeline is one stretch, and what of ours is recorded among them is
/// in it. Our own lists (preludes, card copies sent up, compares) are each
/// one stretch of their own. Unlike [`on`]'s pair around every dispatch,
/// this keeps the card's overlap of one dispatch with the next, and its
/// figures by program compare with larp's.
pub(crate) fn marks_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_CARD_MARKS").is_some_and(|v| v == "1"))
}

/// Timestamps in the ring of marks (a multiple of [`BLOCK`]).
const MARKS: usize = 1 << 21;
/// Timestamps a list takes at a time.
const BLOCK: u32 = 64;
/// Blocks a list takes at most; past them, what it records is in its last stretch.
const BLOCKS: usize = 64;
/// The key of the stretch from a list's start to its first mark.
pub(crate) const LIST_START: usize = 0;
/// The key of a list's close (it begins no stretch).
const CLOSE: usize = usize::MAX;
/// The key of what a host library records into a title's list (the
/// FidelityFX upscaler: `crate::external::record`). Without its own mark its
/// passes went to the stretch of the title's draw before them (issue #148:
/// the depth of field's composite, `456f02b5`, read 0.29 ms in every scene,
/// with five million compute invocations a frame in its stretch).
pub(crate) const EXTERNAL: usize = 6;

/// The phase of work recorded outside the title's render phases
/// ([`title_phase`]).
pub(crate) const OUTSIDE: u32 = u32::MAX;
/// The phase of our own lists ([`own_open`]): none of the title's, named
/// apart from [`OUTSIDE`] (larp counts its own lists there).
pub(crate) const OWN_LISTS: u32 = u32::MAX - 1;

thread_local! {
    /// The title's render phase this thread records ([`title_phase`]).
    static PHASE: std::cell::Cell<u32> = const { std::cell::Cell::new(OUTSIDE) };
}

/// Which of the title's render phases the work recorded on this thread from
/// here on is of ([`OUTSIDE`]: none), and the one said before. Set around the
/// title's `frame_render_phase_invoke` (`victory_hle::phase_times`), as larp
/// names its `SCOPE` (`cardzones::title_records`); a thread that translates
/// written-down calls (`crate::list::thin`) takes the phase the title's
/// thread was in at each call from the stream.
pub(crate) fn title_phase(phase: u32) -> u32 {
    PHASE.replace(phase)
}

/// The phase [`title_phase`] said last on this thread.
#[inline]
pub(crate) fn phase() -> u32 {
    PHASE.get()
}

/// The names of the title's render phases (`victory_hle::phase_times`).
static PHASE_NAMES: std::sync::OnceLock<&'static [(u32, &'static str)]> = std::sync::OnceLock::new();

/// Names the title's render phases by number, for the line by phase.
pub(crate) fn phase_names(names: &'static [(u32, &'static str)]) {
    let _ = PHASE_NAMES.set(names);
}

/// A phase's name in the line by phase, as larp writes it.
fn phase_name(phase: u32) -> String {
    match phase {
        OUTSIDE => "outside render phases".to_owned(),
        OWN_LISTS => "our own lists (outside render phases)".to_owned(),
        _ => match PHASE_NAMES.get().and_then(|n| n.iter().find(|(id, _)| *id == phase)) {
            Some((_, name)) => format!("phase {phase}: {name}"),
            None => format!("phase {phase}"),
        },
    }
}

/// Adds a list's stretches to `phases` by the phase of their marks
/// (`marks[i]`: the key and phase of the stretch from `ticks[i]` to
/// `ticks[i + 1]`): marks of one phase in a row are one stretch of it, as
/// larp sums them (`accumulate_phase_spans`). Per phase: stretches, ticks,
/// the longest stretch's ticks.
fn add_phases(phases: &mut HashMap<u32, (u64, u64, u64)>, marks: &[(usize, u32)], ticks: &[u64]) {
    let mut i = 0;
    while i < marks.len() && i + 1 < ticks.len() {
        let phase = marks[i].1;
        let end = (i + 1..marks.len()).find(|&j| marks[j].1 != phase).unwrap_or(marks.len()).min(ticks.len() - 1);
        let took = ticks[end].saturating_sub(ticks[i]);
        let e = phases.entry(phase).or_default();
        *e = (e.0 + 1, e.1 + took, e.2.max(took));
        i = end;
    }
}

static MARK_RING: std::sync::OnceLock<Option<Ring>> = std::sync::OnceLock::new();
static MARK_NEXT: AtomicU64 = AtomicU64::new(0);

fn mark_ring() -> Option<&'static Ring> {
    MARK_RING
        .get_or_init(|| {
            let host = super::host()?;
            host.make_mark_ring()
                .inspect_err(|e| tracing::warn!(error = %e, "no marks of the card's time"))
                .ok()
        })
        .as_ref()
}

impl Host {
    fn make_mark_ring(&self) -> windows::core::Result<Ring> {
        // SAFETY: plain object creation; the mapping holds `MARKS` timestamps.
        unsafe {
            let mut heap: Option<ID3D12QueryHeap> = None;
            self.device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: MARKS as u32,
                    NodeMask: 0,
                },
                &mut heap,
            )?;
            let heap = heap.ok_or_else(windows::core::Error::empty)?;
            let back = self.read_back_buffer(8 * MARKS as u64).ok_or_else(windows::core::Error::empty)?;
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data))?;
            std::ptr::write_bytes(data.cast::<u8>(), 0, 8 * MARKS);
            Ok(Ring {
                heap,
                back,
                data: data as usize,
                ticks_per_ms: self.queue.GetTimestampFrequency()? as f64 / 1000.0,
            })
        }
    }
}

/// The marks of a list being recorded.
#[derive(Default)]
pub(crate) struct Open {
    /// The blocks of the ring it took: first timestamp, how many used.
    blocks: Vec<(u32, u32)>,
    /// The key of each mark and the title's render phase it was made in
    /// ([`phase`]), in order.
    keys: Vec<(usize, u32)>,
    /// With `VICTORY_MESH_STATS`: the pipeline-statistics query of the
    /// stretch going on (its slot) and the stretch's key ([`stats_on`]).
    stats: Option<(u32, usize)>,
}

impl Open {
    /// The next timestamp of the list's; `None` past its last block (the
    /// close always has one).
    fn take(&mut self, closing: bool) -> Option<u32> {
        if let Some((first, used)) = self.blocks.last_mut()
            && *used < BLOCK
        {
            *used += 1;
            return Some(*first + *used - 1);
        }
        if self.blocks.len() >= BLOCKS - usize::from(!closing) {
            return None;
        }
        let first = (MARK_NEXT.fetch_add(u64::from(BLOCK), Relaxed) % MARKS as u64) as u32;
        self.blocks.push((first, 1));
        Some(first)
    }

    /// A mark of `key` in render phase `phase` here, unless the stretch going
    /// on is of that key and phase (larp's key: what and scope).
    fn mark(&mut self, list: &ID3D12GraphicsCommandList, key: usize, phase: u32, name: &str) {
        let last = self.keys.last().copied();
        if last == Some((key, phase)) {
            return;
        }
        // (A phase changed under one kind: its statistics go on.)
        if stats_on() && last.map(|k| k.0) != Some(key) {
            self.stats_end(list);
            if counted(key, name) {
                self.stats = stats_begin(list, key);
            }
        }
        let Some(ring) = mark_ring() else {
            return;
        };
        let Some(at) = self.take(false) else {
            return;
        };
        // SAFETY: an open list; the timestamp is inside the heap.
        unsafe { list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, at) };
        self.keys.push((key, phase));
        named(key, name);
    }

    /// The last mark, and the list's timestamps resolved into the ring's
    /// read-back buffer; read when its frame has run ([`marks_line`]).
    fn close(mut self, list: &ID3D12GraphicsCommandList) {
        self.stats_end(list);
        let Some(ring) = mark_ring() else {
            return;
        };
        if self.keys.is_empty() {
            return;
        }
        let Some(at) = self.take(true) else {
            return;
        };
        // SAFETY: an open list; timestamps inside the heap, each block's
        // read-back place inside the buffer (eight bytes a timestamp).
        unsafe {
            list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, at);
            for &(first, used) in &self.blocks {
                list.ResolveQueryData(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, first, used, &ring.back, 8 * u64::from(first));
            }
        }
        self.keys.push((CLOSE, OUTSIDE));
        let mut sums = MARK_SUMS.lock().unwrap_or_else(|e| e.into_inner());
        let sums = sums.get_or_insert_with(Default::default);
        sums.closed.push(Closed {
            open: self,
            frame: crate::frame::current(),
        });
        if sums.closed.len().is_multiple_of(1024) {
            read_marks(ring, sums, crate::frame::current());
        }
    }
}

/// A list's marks after its close, until its frame has run.
struct Closed {
    open: Open,
    frame: u64,
}

#[derive(Default)]
struct MarkSums {
    closed: Vec<Closed>,
    /// By key: stretches, ticks, the longest stretch's ticks.
    kinds: HashMap<usize, (u64, u64, u64)>,
    /// The same by the title's render phase ([`add_phases`]).
    phases: HashMap<u32, (u64, u64, u64)>,
    /// Lists read, and lists whose marks were never written.
    lists: u64,
    lost: u64,
}

static MARK_SUMS: Mutex<Option<MarkSums>> = Mutex::new(None);
static MARK_NAMES: Mutex<Option<HashMap<usize, String>>> = Mutex::new(None);

/// `key`'s name, kept once (each thread asks the shared map once a key).
fn named(key: usize, name: &str) {
    thread_local! {
        static KNOWN: std::cell::RefCell<std::collections::HashSet<usize>> = std::cell::RefCell::new(Default::default());
    }
    if KNOWN.with(|k| k.borrow_mut().insert(key)) {
        let mut names = MARK_NAMES.lock().unwrap_or_else(|e| e.into_inner());
        names.get_or_insert_with(HashMap::new).entry(key).or_insert_with(|| name.to_owned());
    }
}

/// A mark into the title's host list whose marks `slot` holds: at its start
/// (`start`, after a reset: the marks of its last recording are dropped) or
/// where the work recorded becomes of `key`.
pub(crate) fn mark(slot: &Mutex<Option<Open>>, list: &ID3D12GraphicsCommandList, key: usize, name: &str, start: bool) {
    if !marks_on() {
        return;
    }
    if stats_on() && !start {
        stats_op(key, name);
    }
    let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
    if start {
        *slot = None;
    }
    // (A list used before its first reset: its start is here.)
    slot.get_or_insert_with(Open::default).mark(list, key, phase(), name);
}

/// The close of the title's host list whose marks `slot` holds.
pub(crate) fn mark_close(slot: &Mutex<Option<Open>>, list: &ID3D12GraphicsCommandList) {
    if !marks_on() {
        return;
    }
    if let Some(open) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
        open.close(list);
    }
}

/// The start of one of our own lists, one stretch of `key` to its close
/// ([`own_close`]); `None` without the marks.
pub(crate) fn own_open(list: &ID3D12GraphicsCommandList, key: usize, name: &str) -> Option<Open> {
    if !marks_on() {
        return None;
    }
    let mut open = Open::default();
    open.mark(list, key, OWN_LISTS, name);
    Some(open)
}

/// The close of one of our own lists that [`own_open`] marked.
pub(crate) fn own_close(list: &ID3D12GraphicsCommandList, open: Option<Open>) {
    if let Some(open) = open {
        open.close(list);
    }
}

/// Reads the marks of lists whose frames have run.
fn read_marks(ring: &Ring, sums: &mut MarkSums, now: u64) {
    let closed = std::mem::take(&mut sums.closed);
    let mut ticks: Vec<u64> = Vec::new();
    for c in closed {
        if c.frame + 3 > now {
            sums.closed.push(c);
            continue;
        }
        ticks.clear();
        for &(first, used) in &c.open.blocks {
            for i in first..first + used {
                // SAFETY: inside the mapping; the card writes whole words.
                ticks.push(unsafe { (ring.data as *const u64).add(i as usize).read_volatile() });
            }
        }
        if ticks.contains(&0) {
            if c.frame + 30 > now {
                sums.closed.push(c);
            } else {
                sums.lost += 1;
            }
            continue;
        }
        for &(first, used) in &c.open.blocks {
            // SAFETY: as above; the CPU clears what it read.
            unsafe { std::ptr::write_bytes((ring.data as *mut u64).add(first as usize), 0, used as usize) };
        }
        sums.lists += 1;
        for (i, pair) in ticks.windows(2).enumerate() {
            let took = pair[1].saturating_sub(pair[0]);
            let e = sums.kinds.entry(c.open.keys[i].0).or_default();
            *e = (e.0 + 1, e.1 + took, e.2.max(took));
        }
        let marks = ticks.len().saturating_sub(1).min(c.open.keys.len());
        add_phases(&mut sums.phases, &c.open.keys[..marks], &ticks);
    }
}

/// For the frame-rate line: the marked stretches since the last one, per
/// frame, the heaviest forty as larp prints its own.
pub(crate) fn marks_line(frames: f64) {
    stats_line(frames);
    let Some(ring) = MARK_RING.get().and_then(Option::as_ref) else {
        return;
    };
    let mut guard = MARK_SUMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(sums) = guard.as_mut() else {
        return;
    };
    read_marks(ring, sums, crate::frame::current());
    let ms = |ticks: u64| ticks as f64 / ring.ticks_per_ms;
    let names = MARK_NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let name = |key: usize| -> String {
        names.as_ref().and_then(|n| n.get(&key)).cloned().unwrap_or_else(|| format!("{key:#x}"))
    };
    let all: u64 = sums.kinds.values().map(|k| k.1).sum();
    let mut top: Vec<(usize, (u64, u64, u64))> = sums.kinds.drain().collect();
    top.sort_unstable_by_key(|(_, (_, t, _))| std::cmp::Reverse(*t));
    let kinds = top.len();
    let heaviest: Vec<String> = top
        .into_iter()
        .take(40)
        .map(|(key, (n, t, longest))| format!("{} {:.3} ({:.1}, {:.3})", name(key), ms(t) / frames, n as f64 / frames, ms(longest)))
        .collect();
    tracing::info!(
        "the card's time by what ran, marked where the kind of work changes (VICTORY_CARD_MARKS=1), per frame: {:.2} ms in \
         {} kinds and {:.1} lists, {:.1} lists never written; the heaviest as ms a frame (stretches a frame, the longest \
         stretch in ms): {}",
        ms(all) / frames,
        kinds,
        sums.lists as f64 / frames,
        sums.lost as f64 / frames,
        heaviest.join("; ")
    );
    // All of the stretches again, by the title's render phase they were
    // recorded in, in larp's words (`LARP_CARD_TIMES`).
    let mut phases: Vec<(u32, (u64, u64, u64))> = sums.phases.drain().collect();
    phases.sort_unstable_by_key(|(_, (_, t, _))| std::cmp::Reverse(*t));
    if !phases.is_empty() {
        let by_phase: Vec<String> = phases
            .into_iter()
            .map(|(phase, (n, t, longest))| {
                format!("{} {:.3} ({:.1}, {:.3})", phase_name(phase), ms(t) / frames, n as f64 / frames, ms(longest))
            })
            .collect();
        tracing::info!(
            "the card's time by render phase (VICTORY_CARD_MARKS=1), per frame over {frames:.0} frames as ms a frame \
             (stretches a frame, the longest stretch in ms): {}",
            by_phase.join("; ")
        );
    }
    sums.lists = 0;
    sums.lost = 0;
}

/// Diagnostics (`VICTORY_MESH_STATS=1`, with `VICTORY_CARD_MARKS=1`; issue
/// #148): how much work the mesh pipelines and the meshlet culler
/// (`3b471c12`, BatchCullMeshlets) were given, per frame, to compare with
/// larp's (`LARP_MESH_STATS`). Each marked stretch of a mesh pipeline or of
/// the culler is counted by a pipeline-statistics query (vertices and
/// primitives into the clipper, pixel and compute invocations; RADV has no
/// mesh-shader invocation counts), and the arguments of each mesh
/// `ExecuteIndirect` are copied out (the groups it launches: the meshlets
/// the culler kept). Queries and copies end vkd3d's render pass where they
/// are: a counting run, not a timing run.
pub(crate) fn stats_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| marks_on() && std::env::var_os("VICTORY_MESH_STATS").is_some_and(|v| v == "1"))
}

/// Whether the stretches of `key` (named `name`) are counted: mesh
/// pipelines and the meshlet culler; with `VICTORY_MESH_STATS_COMPUTE=1`
/// every compute pipeline too (the culling chain before the culler).
fn counted(key: usize, name: &str) -> bool {
    thread_local! {
        static SEEN: std::cell::RefCell<HashMap<usize, bool>> = std::cell::RefCell::new(HashMap::new());
    }
    SEEN.with(|s| {
        *s.borrow_mut().entry(key).or_insert_with(|| {
            name.contains("mesh ")
                || name.contains("3b471c12")
                || (compute_on() && name.contains("compute "))
                || also().iter().any(|h| name.contains(h.as_str()))
        })
    })
}

/// `VICTORY_MESH_STATS_ALSO=<hashes>` (with [`stats_on`], comma-separated
/// program hashes or parts of them): the stretches of pipelines whose name
/// holds one are counted too (issue #148: the depth of field's composite
/// draw, `456f02b5`, whose card time is fixed in every scene).
fn also() -> &'static [String] {
    static ALSO: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    ALSO.get_or_init(|| {
        std::env::var("VICTORY_MESH_STATS_ALSO")
            .map(|v| v.split(',').map(str::trim).filter(|h| !h.is_empty()).map(str::to_owned).collect())
            .unwrap_or_default()
    })
}

/// `VICTORY_MESH_STATS_COMPUTE=1` (with [`stats_on`]): every compute
/// pipeline counted too, with the groups of its direct dispatches (its
/// indirect ones are not read: a kind whose dispatches are all indirect
/// shows ops and no direct ones).
pub(crate) fn compute_on() -> bool {
    static COMPUTE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    stats_on() && *COMPUTE.get_or_init(|| std::env::var_os("VICTORY_MESH_STATS_COMPUTE").is_some_and(|v| v == "1"))
}

/// Queries in the statistics ring.
const STATS: usize = 1 << 16;
/// Mesh argument records in the copy ring (16 bytes each).
const ARGS: usize = 1 << 20;
/// Bytes of one query's statistics.
const STAT_BYTES: usize = std::mem::size_of::<D3D12_QUERY_DATA_PIPELINE_STATISTICS>();

struct StatRing {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    data: usize,
    args: ID3D12Resource,
    args_data: usize,
}

// SAFETY: free-threaded objects, and mappings read and refilled behind a lock.
unsafe impl Send for StatRing {}
// SAFETY: as above.
unsafe impl Sync for StatRing {}

static STAT_RING: std::sync::OnceLock<Option<StatRing>> = std::sync::OnceLock::new();
static STAT_NEXT: AtomicU64 = AtomicU64::new(0);
static ARG_NEXT: AtomicU64 = AtomicU64::new(0);

fn stat_ring() -> Option<&'static StatRing> {
    STAT_RING
        .get_or_init(|| {
            let host = super::host()?;
            host.make_stat_ring()
                .inspect_err(|e| tracing::warn!(error = %e, "no mesh work counts"))
                .ok()
        })
        .as_ref()
}

impl Host {
    fn make_stat_ring(&self) -> windows::core::Result<StatRing> {
        // SAFETY: plain object creation; the mappings hold the ring's records,
        // filled with ones (a record never written reads as all ones).
        unsafe {
            let mut heap: Option<ID3D12QueryHeap> = None;
            self.device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS,
                    Count: STATS as u32,
                    NodeMask: 0,
                },
                &mut heap,
            )?;
            let heap = heap.ok_or_else(windows::core::Error::empty)?;
            let back = self
                .read_back_buffer((STAT_BYTES * STATS) as u64)
                .ok_or_else(windows::core::Error::empty)?;
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data))?;
            std::ptr::write_bytes(data.cast::<u8>(), 0xFF, STAT_BYTES * STATS);
            let args = self.read_back_buffer(16 * ARGS as u64).ok_or_else(windows::core::Error::empty)?;
            let mut args_data = std::ptr::null_mut();
            args.Map(0, None, Some(&mut args_data))?;
            std::ptr::write_bytes(args_data.cast::<u8>(), 0xFF, 16 * ARGS);
            Ok(StatRing {
                heap,
                back,
                data: data as usize,
                args,
                args_data: args_data as usize,
            })
        }
    }
}

/// What was counted of one kind since the last line.
#[derive(Default)]
struct KindWork {
    /// Draws and dispatches recorded.
    ops: u64,
    /// Stretches counted by a query, and their sums.
    stretches: u64,
    clipper_in: u64,
    clipper_out: u64,
    pixels: u64,
    compute: u64,
    /// Mesh `ExecuteIndirect`s whose arguments were read, the groups they
    /// launched, those that launched none; and those not read (more than one
    /// record, or a count buffer).
    indirect: u64,
    /// Direct mesh dispatches (their groups are in `groups` too).
    direct: u64,
    groups: u64,
    empty: u64,
    unread: u64,
}

#[derive(Default)]
struct StatSums {
    /// Queries and argument copies recorded, until their frame has run:
    /// slot, key, frame.
    queries: Vec<(u32, usize, u64)>,
    copies: Vec<(u32, usize, u64)>,
    kinds: HashMap<usize, KindWork>,
    lost: u64,
}

static STAT_SUMS: Mutex<Option<StatSums>> = Mutex::new(None);

fn stat_sums<R>(f: impl FnOnce(&mut StatSums) -> R) -> R {
    let mut sums = STAT_SUMS.lock().unwrap_or_else(|e| e.into_inner());
    f(sums.get_or_insert_with(Default::default))
}

/// A draw or dispatch of `key` recorded (counted kinds only).
fn stats_op(key: usize, name: &str) {
    if counted(key, name) {
        named(key, name);
        stat_sums(|s| s.kinds.entry(key).or_default().ops += 1);
    }
}

/// A query begun for a stretch of `key`.
fn stats_begin(list: &ID3D12GraphicsCommandList, key: usize) -> Option<(u32, usize)> {
    let ring = stat_ring()?;
    let slot = (STAT_NEXT.fetch_add(1, Relaxed) % STATS as u64) as u32;
    // SAFETY: an open list; the slot is inside the heap.
    unsafe { list.BeginQuery(&ring.heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS, slot) };
    Some((slot, key))
}

impl Open {
    /// The end of the counted stretch going on, if any, and its read-back.
    fn stats_end(&mut self, list: &ID3D12GraphicsCommandList) {
        let Some((slot, key)) = self.stats.take() else {
            return;
        };
        let Some(ring) = stat_ring() else {
            return;
        };
        // SAFETY: an open list; the query was begun on it; its read-back
        // place is inside the buffer.
        unsafe {
            list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_PIPELINE_STATISTICS, slot);
            list.ResolveQueryData(
                &ring.heap,
                D3D12_QUERY_TYPE_PIPELINE_STATISTICS,
                slot,
                1,
                &ring.back,
                (STAT_BYTES * slot as usize) as u64,
            );
        }
        let frame = crate::frame::current();
        stat_sums(|s| {
            s.queries.push((slot, key, frame));
            if s.queries.len().is_multiple_of(4096) {
                read_stats(ring, s, frame);
            }
        });
    }
}

/// After a mesh `ExecuteIndirect` of `key` (named `name`) recorded into
/// `list` from `args` at `at` (`max` records, `counted` with a count
/// buffer): its one record's three group counts copied out.
pub(crate) fn mesh_args(
    list: &ID3D12GraphicsCommandList,
    key: usize,
    name: &str,
    (args, at): (&ID3D12Resource, u64),
    max: u32,
    count_buffer: bool,
) {
    if !stats_on() {
        return;
    }
    named(key, name);
    if max != 1 || count_buffer {
        stat_sums(|s| s.kinds.entry(key).or_default().unread += 1);
        return;
    }
    let Some(ring) = stat_ring() else {
        return;
    };
    let slot = (ARG_NEXT.fetch_add(1, Relaxed) % ARGS as u64) as u32;
    let barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    // SAFETY: an open list; the barrier names no resource; the record is in
    // the argument buffer and its place inside the ring.
    unsafe {
        list.ResourceBarrier(&[barrier]);
        list.CopyBufferRegion(&ring.args, 16 * u64::from(slot), args, at, 12);
    }
    let frame = crate::frame::current();
    stat_sums(|s| {
        s.copies.push((slot, key, frame));
        if s.copies.len().is_multiple_of(4096) {
            read_stats(ring, s, frame);
        }
    });
}

/// A direct mesh dispatch of `key` (named `name`) of `groups` groups.
pub(crate) fn mesh_direct(key: usize, name: &str, groups: u32) {
    if !stats_on() {
        return;
    }
    named(key, name);
    stat_sums(|s| {
        let k = s.kinds.entry(key).or_default();
        k.direct += 1;
        k.groups += u64::from(groups);
    });
}

/// Reads the queries and copies whose frames have run.
fn read_stats(ring: &StatRing, sums: &mut StatSums, now: u64) {
    let queries = std::mem::take(&mut sums.queries);
    for (slot, key, frame) in queries {
        if frame + 3 > now {
            sums.queries.push((slot, key, frame));
            continue;
        }
        // SAFETY: inside the mapping; the card writes whole words.
        let at = unsafe { (ring.data as *mut u8).add(STAT_BYTES * slot as usize) } as *mut u64;
        let words: Vec<u64> = (0..STAT_BYTES / 8).map(|i| unsafe { at.add(i).read_volatile() }).collect();
        if words[0] == u64::MAX {
            if frame + 30 > now {
                sums.queries.push((slot, key, frame));
            } else {
                sums.lost += 1;
            }
            continue;
        }
        // SAFETY: as above; the CPU refills what it read.
        unsafe { std::ptr::write_bytes(at.cast::<u8>(), 0xFF, STAT_BYTES) };
        // IAVertices, IAPrimitives, VS, GS, GS primitives, C, C primitives, PS, HS, DS, CS.
        let k = sums.kinds.entry(key).or_default();
        k.stretches += 1;
        k.clipper_in += words[5];
        k.clipper_out += words[6];
        k.pixels += words[7];
        k.compute += words[10];
    }
    let copies = std::mem::take(&mut sums.copies);
    for (slot, key, frame) in copies {
        if frame + 3 > now {
            sums.copies.push((slot, key, frame));
            continue;
        }
        // SAFETY: inside the mapping.
        let at = unsafe { (ring.args_data as *mut u32).add(4 * slot as usize) };
        let xyz: [u32; 3] = std::array::from_fn(|i| unsafe { at.add(i).read_volatile() });
        if xyz == [u32::MAX; 3] {
            if frame + 30 > now {
                sums.copies.push((slot, key, frame));
            } else {
                sums.lost += 1;
            }
            continue;
        }
        // SAFETY: as above.
        unsafe { std::ptr::write_bytes(at.cast::<u8>(), 0xFF, 12) };
        let groups = u64::from(xyz[0]) * u64::from(xyz[1]) * u64::from(xyz[2]);
        let k = sums.kinds.entry(key).or_default();
        k.indirect += 1;
        k.groups += groups;
        k.empty += u64::from(groups == 0);
    }
}

/// For the frame-rate line: the counted kinds' work per frame.
fn stats_line(frames: f64) {
    let Some(ring) = STAT_RING.get().and_then(Option::as_ref) else {
        return;
    };
    let mut guard = STAT_SUMS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(sums) = guard.as_mut() else {
        return;
    };
    read_stats(ring, sums, crate::frame::current());
    let names = MARK_NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let name = |key: usize| -> String {
        names.as_ref().and_then(|n| n.get(&key)).cloned().unwrap_or_else(|| format!("{key:#x}"))
    };
    let mut kinds: Vec<(usize, KindWork)> = sums.kinds.drain().collect();
    kinds.sort_unstable_by_key(|(_, k)| std::cmp::Reverse(k.groups + k.compute / 64 + k.clipper_in));
    let f = |v: u64| v as f64 / frames;
    let lines: Vec<String> = kinds
        .iter()
        .map(|(key, k)| {
            format!(
                "{} ops {:.1}, stretches {:.1}, clipper in {:.0} out {:.0}, pixels {:.0}, compute invocations {:.0}, \
                 indirect {:.1} direct {:.1} groups {:.1} ({:.2} an indirect draw, {:.1} empty, {:.1} unread)",
                name(*key),
                f(k.ops),
                f(k.stretches),
                f(k.clipper_in),
                f(k.clipper_out),
                f(k.pixels),
                f(k.compute),
                f(k.indirect),
                f(k.direct),
                f(k.groups),
                if k.indirect > 0 { k.groups as f64 / k.indirect as f64 } else { 0.0 },
                f(k.empty),
                f(k.unread),
            )
        })
        .collect();
    let all = |g: fn(&KindWork) -> u64| f(kinds.iter().map(|(_, k)| g(k)).sum());
    let mesh_groups = f(kinds.iter().filter(|(key, _)| name(*key).contains("mesh ")).map(|(_, k)| k.groups).sum());
    tracing::info!(
        "mesh work (VICTORY_MESH_STATS=1), per frame: mesh groups {:.0}, clipper in {:.0}, pixels {:.0}, culler compute \
         invocations {:.0}; {} kinds, {:.1} lost a frame: {}",
        mesh_groups,
        all(|k| k.clipper_in),
        all(|k| k.pixels),
        all(|k| k.compute),
        kinds.len(),
        f(sums.lost),
        lines.join("; ")
    );
    sums.lost = 0;
}

#[cfg(test)]
mod phase_tests {
    use super::{CLOSE, HashMap, OUTSIDE, OWN_LISTS, add_phases, phase, phase_name, title_phase};

    /// Marks of one phase in a row are one stretch of it, and a stretch runs
    /// to the next mark of another phase (larp's
    /// `phase_spans_coalesce_contiguous_marks_and_bucket_unscoped`).
    #[test]
    fn marks_of_one_phase_in_a_row_are_one_stretch_of_it() {
        let marks = [(0x10, 21), (0x20, 21), (0x30, OUTSIDE), (0x40, 35), (0x10, 21)];
        let ticks = [100u64, 140, 210, 230, 530, 590];
        let mut phases = HashMap::new();
        add_phases(&mut phases, &marks, &ticks);
        assert_eq!(phases[&21], (2, (210 - 100) + (590 - 530), 110));
        assert_eq!(phases[&35], (1, 300, 300));
        assert_eq!(phases[&OUTSIDE], (1, 20, 20));
        // Every tick of the list is in one phase or another.
        assert_eq!(phases.values().map(|p| p.1).sum::<u64>(), 590 - 100);
        // A second list adds to the same phases.
        add_phases(&mut phases, &[(0x50, 21)], &[1000, 1040]);
        assert_eq!(phases[&21], (3, 170 + 40, 110));
    }

    /// The close's own entry (behind the last timestamp) begins no stretch,
    /// and fewer timestamps than marks (a list cut short) sum what there is.
    #[test]
    fn the_close_and_a_short_list_add_nothing_past_the_last_timestamp() {
        let mut phases = HashMap::new();
        let marks = [(0x10, 1), (0x20, 1), (CLOSE, OUTSIDE)];
        add_phases(&mut phases, &marks[..2], &[0, 5, 9]);
        assert_eq!(phases.len(), 1);
        assert_eq!(phases[&1], (1, 9, 9));
        let mut short = HashMap::new();
        add_phases(&mut short, &[(0x10, 1), (0x20, 2), (0x30, 3)], &[0, 5]);
        assert_eq!(short.len(), 1);
        assert_eq!(short[&1], (1, 5, 5));
    }

    /// The phase is per thread, and what was said before comes back.
    #[test]
    fn the_phase_is_said_per_thread_and_put_back() {
        assert_eq!(phase(), OUTSIDE);
        let before = title_phase(11);
        assert_eq!((before, phase()), (OUTSIDE, 11));
        std::thread::spawn(|| assert_eq!(phase(), OUTSIDE)).join().unwrap();
        title_phase(before);
        assert_eq!(phase(), OUTSIDE);
        assert_eq!(phase_name(OUTSIDE), "outside render phases");
        assert_eq!(phase_name(OWN_LISTS), "our own lists (outside render phases)");
        assert_eq!(phase_name(250), "phase 250");
    }
}
