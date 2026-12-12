//! Command allocators and command lists.
//!
//! The title's inlined code writes packets into a list only while its put
//! pointer is below a limit, and calls the list's method otherwise. Our
//! lists keep the pointer and every limit at zero, so every command reaches
//! the table as a call.
//!
//! Each list records onto a host command list as its methods are called
//! (decision 0007); draw state lives in `crate::draw`. Methods not
//! written yet log once with their caller, so a run lists what to do next.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::mem::offset_of;

use crate::object::{
    self, ALLOCATOR, E_INVALIDARG, HRESULT, Iid, LIST, Object, S_OK, Table, This, guid,
};
use crate::queue::Written;
use crate::resource::PAGEABLE_IIDS;

#[cfg(windows)]
pub(crate) mod sized;
#[cfg(windows)]
pub(crate) mod thin;

const ALLOCATOR_IIDS: [Iid; 4] = [
    guid(
        0x6102dee4,
        0xaf59,
        0x4b09,
        [0xb9, 0x99, 0xb4, 0x4d, 0x73, 0xf0, 0x9b, 0x24],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

/// The list interfaces up to `ID3D12GraphicsCommandList6` (the table has
/// all their slots): those whose ids are the same as on PC, the console's
/// own List5 and List6 (the title asks for List6), then the
/// device child's.
const LIST_IIDS: [Iid; 10] = [
    guid(
        0x7116d91c,
        0xe7e4,
        0x47ce,
        [0xb8, 0xc6, 0xec, 0x81, 0x68, 0xf4, 0x37, 0xe5],
    ),
    guid(
        0x5b160d0f,
        0xac1b,
        0x4185,
        [0x8b, 0xa8, 0xb3, 0xae, 0x42, 0xa5, 0xa4, 0x55],
    ),
    guid(
        0x553103fb,
        0x1fe7,
        0x4557,
        [0xbb, 0x38, 0x94, 0x6d, 0x7d, 0x0e, 0x7c, 0xa7],
    ),
    guid(
        0x38c3e585,
        0xff17,
        0x412c,
        [0x91, 0x50, 0x4f, 0xc6, 0xf9, 0xd7, 0x2a, 0x28],
    ),
    guid(
        0x6fda83a7,
        0xb84c,
        0x4e38,
        [0x9a, 0xc8, 0xc7, 0xbd, 0x22, 0x01, 0x6b, 0x3d],
    ),
    guid(
        0x8754318e,
        0xd3a9,
        0x4541,
        [0x98, 0xcf, 0x64, 0x5b, 0x50, 0xdc, 0x48, 0x74],
    ),
    guid(
        0x55050859,
        0x4024,
        0x474c,
        [0x98, 0xcf, 0x64, 0x5b, 0x51, 0xdc, 0x48, 0x74],
    ),
    guid(
        0xc3827890,
        0x4024,
        0x474c,
        [0x98, 0xcf, 0x64, 0x5b, 0x51, 0xdc, 0x48, 0x74],
    ),
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
struct Allocator {
    object: Object,
    kind: u32,
}

/// The layout the title's inlined code reads.
#[repr(C)]
struct List {
    object: Object,
    kind: u32,
    /// The put pointer, then the plain, draw, API and unbiased API limits:
    /// all zero, so every inline check fails.
    put: [u64; 5],
    reserved: [u32; 64],
    /// State the inline code keeps for building packets; unused by us.
    graphics_root_headers: [u32; 128],
    compute_root_headers: [u32; 128],
    pipeline_shadow: [u32; 8],
    /// Newer titles' lists are larger: the title's state flush
    /// (title+0x32786) copies a pipeline's 32 bytes to +0x544..+0x564 and
    /// tests +0x548, so its layout runs past 0x560. Its size is unknown;
    /// this keeps our fields clear of whatever the title writes there.
    newer: [u32; 256],
    /// Ours, after the console layout: memory handed out by
    /// [`allocate_upload`], kept until the list is reset; the host list the
    /// calls record into (decision 0007), and the draw state the title set.
    uploads: std::sync::Mutex<Vec<Upload>>,
    #[cfg(windows)]
    host: Option<crate::host::HostList>,
    #[cfg(windows)]
    state: std::sync::Mutex<crate::draw::State>,
    /// The parts of the recording before `host`, in order, each closed: the
    /// list is cut at its waits for memory values ([`cut`]).
    #[cfg(windows)]
    earlier: Vec<Part>,
    /// The waits recorded before the first work of `host`: the queue stands
    /// at them before it runs `host`.
    #[cfg(windows)]
    gate: Vec<ValueWait>,
    /// With `VICTORY_THIN=1`, of a list the title has: what it wrote down
    /// ([`thin`]; then there is no `host`).
    #[cfg(windows)]
    thin: thin::Front,
    /// In a list of ours that written-down calls are translated into: the
    /// words translated into its host list (since the last cut, [`cut`]),
    /// for what the host list has carried (`sized`).
    #[cfg(windows)]
    recorded: u32,
}

/// One part of a title list cut at its waits: the waits the queue stands
/// at, then the host list that runs once they are met.
#[cfg(windows)]
struct Part {
    waits: Vec<ValueWait>,
    host: crate::host::HostList,
}
const _: () = assert!(offset_of!(List, put) == 0x18);
const _: () = assert!(offset_of!(List, pipeline_shadow) + 32 == 0x560);

/// Runs `f` with the host list and draw state of a title list, if there
/// is a host GPU.
#[cfg(windows)]
pub(crate) fn with_state(this: This, f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State)) {
    let Some(list) = host_list(this) else { return };
    #[cfg(feature = "diagnostics")]
    let started = crate::clock::Instant::now();
    // SAFETY: the title passes one of our lists.
    let state = unsafe { &(*this.cast::<List>()).state };
    f(list, &mut state.lock().unwrap_or_else(|e| e.into_inner()));
    #[cfg(feature = "diagnostics")]
    crate::copystat::recorded(started);
}

/// Records a hardware ray-tracing structure operation (`VICTORY_HWRT=1`,
/// [`crate::hwrt`]) at the current place of title list `this`: in its thin
/// stream when there is one, so that it runs in the title's order.
#[cfg(windows)]
pub(crate) fn record_hwrt(this: This, op: crate::hwrt::HwRtOp) {
    if this.is_null() {
        return;
    }
    if thin::on() {
        thin::record_hwrt(this, op);
    } else {
        with_state(this, |list, state| crate::hwrt::execute_op(list, state, op));
    }
}

/// The submission of `lists` has run: each gives its descriptor tables'
/// slots back ([`crate::draw::State::tables_done`]). A list cut at waits
/// keeps them: its state goes with its last part.
#[cfg(windows)]
pub(crate) fn tables_done(lists: &[This]) {
    for &this in lists {
        if this.is_null() {
            continue;
        }
        // SAFETY: the title passes our lists.
        let list = unsafe { &*this.cast::<List>() };
        if list.earlier.is_empty() {
            list.state.lock().unwrap_or_else(|e| e.into_inner()).tables_done();
        }
    }
}

/// The host list behind a title list, if there is a host GPU.
#[cfg(windows)]
pub(crate) fn host_list<'a>(this: This) -> Option<&'a crate::host::HostList> {
    if this.is_null() {
        return None;
    }
    // SAFETY: the title passes one of our lists.
    unsafe { (*this.cast::<List>()).host.as_ref() }
}

/// The host side of a submitted list, taken from it: a queue that waits
/// for a fence runs it later, and the title may reset the list meanwhile.
/// With it go the upload memory and the dynamic descriptor slots its
/// commands name, kept until it has run.
#[cfg(windows)]
pub(crate) struct Detached {
    host: crate::host::HostList,
    _uploads: Vec<Upload>,
    _state: crate::draw::State,
}

#[cfg(windows)]
impl Detached {
    pub(crate) fn host(&self) -> &crate::host::HostList {
        &self.host
    }

    /// Releases this list's dynamic descriptor slots once its GPU submission
    /// has completed, without waiting for the full `bury_lag` (64 submissions)
    /// allocator delay: preventing dynamic slot exhaustion at ~10k draws/frame.
    #[allow(dead_code)]
    pub(crate) fn release_tables(&mut self) {
        self._state.tables_done();
    }

    /// Moves this list's completed dynamic descriptor slots and kept resources
    /// into landing-wide batch buffers for a single coalesced null + release.
    pub(crate) fn take_tables_done(
        &mut self,
        dynamic_out: &mut Vec<(usize, u32, u32)>,
        kept_out: &mut Vec<windows::Win32::Graphics::Direct3D12::ID3D12Resource>,
    ) {
        self._state.take_tables_done(dynamic_out, kept_out);
    }
}

/// A host list that has run and waits to be used again, and the bytes of
/// upload memory it keeps.
#[cfg(windows)]
struct Idle(crate::host::HostList, u64);

// SAFETY: D3D12 objects are free-threaded, and an idle list is touched by
// nobody until it is taken out again.
#[cfg(windows)]
unsafe impl Send for Idle {}

/// Host lists that have run, reset and ready to record: the host side of
/// a list a queue held, or of a part of a list cut at a wait, is taken
/// from the title's list at its submission, and the title's list needs
/// another. Each was made new and thrown away after its run: a hundred a
/// frame in gameplay, each two command allocators and two lists, and for
/// four in ten a budget and an argument buffer (run 61: "104 host lists
/// made 21.2 ms" a frame, and the graphics kernel's time to free them).
#[cfg(windows)]
static IDLE: std::sync::Mutex<Pool> = std::sync::Mutex::new(Pool { lists: Vec::new(), bytes: 0, classes: Vec::new() });

/// The idle host lists in the order they came back, the bytes of upload
/// memory they keep between them, and the class of size of each
/// ([`sized::class`] of what it carried).
#[cfg(windows)]
struct Pool {
    lists: Vec<Idle>,
    bytes: u64,
    classes: Vec<u8>,
}

/// The most host lists kept idle (128 were too few: flights land several at
/// a time, so lists were thrown away and others made in the same frame, with
/// their preludes and buffers, 12 % of the submitting thread in the opening,
/// profile cpu-1), and the most upload memory they may keep
/// between them (a list keeps scratch chunks over a reset only while lists
/// do not share them, `VICTORY_SCRATCH_POOL=0`).
#[cfg(windows)]
const IDLE_MOST: (usize, u64) = (512, 256 << 20);

/// [`IDLE_MOST`]; with [`bare`] every host list that is not recording or
/// running is idle here, none waits in a list of ours, so more are kept (a
/// host list thrown away is its command stream unmapped, what
/// `VICTORY_LIST_BY_SIZE` is there to spare).
#[cfg(windows)]
fn idle_most() -> (usize, u64) {
    if bare() { (4096, IDLE_MOST.1) } else { IDLE_MOST }
}

/// Whether the lists of ours that written-down calls are translated into
/// hold no host list between their submission and their next recording
/// (`VICTORY_LIST_BY_SIZE`, [`sized::mode`]): [`detach`] leaves them none
/// and `thin::back_list` takes one when the recording begins.
#[cfg(windows)]
fn bare() -> bool {
    sized::mode() != 0 && thin::on()
}

/// The class a host list is taken by for a recording expected to have
/// `words` words; none unless host lists are taken by size.
#[cfg(windows)]
fn wanted_class(words: u32) -> Option<u8> {
    (sized::mode() == 1 && thin::on()).then(|| sized::class(words))
}

/// Whether host lists that have run are used again (on by default;
/// `VICTORY_LIST_POOL=0`: each is made new and thrown away, as before).
#[cfg(windows)]
fn pools() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LIST_POOL").is_none_or(|v| v != "0"))
}

#[cfg(windows)]
fn pool_on_create() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_LIST_CREATE_POOL") { return on; }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let reuse = std::env::var_os("VICTORY_LIST_CREATE_POOL").is_none_or(|v| v != "0");
        tracing::info!(reuse, "host list reuse at construction");
        reuse
    })
}

#[cfg(windows)]
#[track_caller]
fn new_host_list() -> Option<crate::host::HostList> {
    match crate::host::host()?.new_list() {
        Ok(list) => Some(list),
        Err(e) => {
            tracing::warn!(error = %e, "no host command list");
            None
        }
    }
}

/// A host list open for recording: one that has run, as a title's list is
/// after its reset, or a new one.
#[cfg(windows)]
fn fresh_list() -> Option<crate::host::HostList> {
    fresh_list_of(None)
}

/// [`fresh_list`]; with `want` the idle one [`sized::pick`] names for a
/// recording of that class, without it the last that came back.
#[cfg(windows)]
fn fresh_list_of(want: Option<u8>) -> Option<crate::host::HostList> {
    let idle = {
        let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
        let at = match want {
            Some(want) => sized::pick(&idle.classes, want),
            None => idle.lists.len().checked_sub(1),
        };
        at.map(|at| {
            let class = idle.classes.swap_remove(at);
            let taken = idle.lists.swap_remove(at);
            idle.bytes -= taken.1;
            (taken, class)
        })
    };
    match idle {
        Some((Idle(list, _), class)) => {
            if let Some(want) = want {
                sized::taken(want, class);
            }
            Some(list)
        }
        None => {
            if let Some(want) = want {
                sized::taken(want, 0);
            }
            new_host_list()
        }
    }
}

/// The host sides of lists whose submission has run (submissions are
/// waited for; `ran` names the ones it ran, by their place in `lists`):
/// what they held is let go, as before, and the host lists are reset and
/// kept for [`fresh_list`].
#[cfg(windows)]
pub(crate) fn recycle(lists: Vec<Detached>, ran: &[usize]) {
    if !pools() {
        return;
    }
    for (i, Detached { host, _uploads, _state }) in lists.into_iter().enumerate() {
        // The descriptor slots and the upload memory its commands named.
        drop(_state);
        drop(_uploads);
        if !ran.contains(&i) {
            continue;
        }
        let most = idle_most();
        if IDLE.lock().unwrap_or_else(|e| e.into_inner()).lists.len() >= most.0 {
            host.give_prelude();
            continue;
        }
        // As the title's reset does: what the list kept for its commands
        // goes, its allocators stay.
        host.reset();
        let bytes = host.scratch_kept();
        let class = sized::class(host.carried());
        let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
        if idle.lists.len() < most.0 && idle.bytes + bytes <= most.1 {
            idle.lists.push(Idle(host, bytes));
            idle.classes.push(class);
            idle.bytes += bytes;
        }
    }
}

/// A wait for a memory value recorded into list `this`, with waits cut
/// into lists (`crate::queue::cuts`). On the console the queue runs the
/// list up to the wait, stands there until the value is in memory, and
/// runs on; the list's bottom-of-pipe writes before the wait are done by
/// then, and other queues may be waiting for exactly those. So the
/// recording is cut here: the host list so far is closed and kept as a
/// part of its own ([`Part`]), the title's calls record into a new host
/// list from here on, and the wait stands before that one. A submission
/// then gives the queue the parts in order ([`detach_parts`]).
///
/// A wait before any work (the first call after a reset, or a wait right
/// after another) cuts nothing: it joins the waits before the current
/// host list.
/// shortcut: a bottom-of-pipe write is done when its part has run, not at
/// its place in the part: a queue waiting for it starts later than on the
/// console, never earlier, and nothing can wait for itself that way (a
/// part has no wait after its first work).
#[cfg(windows)]
static CUTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The host list of `list` is told the words translated into it
/// ([`List::recorded`]), when its part of a recording ends: at a cut, and
/// when the recording closes.
#[cfg(windows)]
fn carried(list: &mut List) {
    let words = std::mem::take(&mut list.recorded);
    if let Some(host) = list.host.as_ref() {
        sized::closed(words, host.carry(words));
    }
}

#[cfg(windows)]
fn cut(this: This, wait: ValueWait) {
    if this.is_null() {
        return;
    }
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    let Some(current) = list.host.as_ref() else {
        return;
    };
    if current.untouched() {
        list.gate.push(wait);
        return;
    }
    // (Taken by size, the part after the wait is expected as large as
    // what the list's host list has held, the part before it included.)
    carried(list);
    let Some(current) = list.host.as_ref() else {
        return;
    };
    let Some(fresh) = fresh_list_of(wanted_class(current.carried())) else {
        // shortcut: without a new host list the wait stands before the part
        // it was recorded in.
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("no host list for the part after a wait: the wait moves to the part's start"));
        list.gate.push(wait);
        return;
    };
    current.close();
    if CUTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
        tracing::info!(parts = list.earlier.len() + 2, "a list is cut at a wait for a memory value");
    }
    if let Some(done) = list.host.replace(fresh) {
        let waits = std::mem::replace(&mut list.gate, vec![wait]);
        list.earlier.push(Part { waits, host: done });
    }
    // What the title set so far, on the new host list.
    if let Some(host) = list.host.as_ref() {
        list.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replay(host);
    }
}

/// Whether list `this` recorded a wait for a memory value (with waits cut
/// into lists).
#[cfg(windows)]
pub(crate) fn cut_list(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    // SAFETY: one of our lists, closed and submitted: nothing records
    // into it.
    let list = unsafe { &*this.cast::<List>() };
    !list.earlier.is_empty() || !list.gate.is_empty()
}

/// What a queue is given for submitted lists that were cut at their waits:
/// the waits it stands at, the host lists it runs once they are met, and
/// the order those run in.
#[cfg(windows)]
pub(crate) type Parts = Vec<(Vec<ValueWait>, Vec<Detached>, Vec<usize>)>;

/// Takes the host sides of the submitted `lists`, part by part ([`cut`]),
/// and leaves each list a new, closed host list for its next reset, as
/// [`detach`] does. What comes back is in the order the queue runs it: a
/// new entry starts at every part that has waits; host lists without
/// waits join the entry before them. The list's upload memory and draw
/// state (its dynamic descriptor slots) go with its last part, which runs
/// last.
/// shortcut: a list the submission names a second time runs again only if
/// it has one part and that part is in the entry being filled; otherwise
/// the second naming is dropped (logged once).
#[cfg(windows)]
pub(crate) fn detach_parts(lists: &[This]) -> Parts {
    let mut parts: Parts = vec![(Vec::new(), Vec::new(), Vec::new())];
    // The lists taken: where its one host list is (entry, place), or none
    // for a list of several parts.
    let mut seen: Vec<(This, Option<(usize, usize)>)> = Vec::new();
    for &this in lists {
        if this.is_null() {
            continue;
        }
        if let Some(&(_, at)) = seen.iter().find(|(t, _)| *t == this) {
            match at {
                Some((entry, place)) if entry + 1 == parts.len() => parts[entry].2.push(place),
                _ => {
                    static ONCE: std::sync::Once = std::sync::Once::new();
                    ONCE.call_once(|| {
                        tracing::warn!("a list named twice by a submission that waits for memory values runs once")
                    });
                }
            }
            continue;
        }
        let Some(fresh) = closed_fresh() else {
            continue;
        };
        // SAFETY: one of our lists, closed and submitted: nothing records
        // into it until the title resets it.
        let list = unsafe { &mut *this.cast_mut().cast::<List>() };
        let Some(host) = std::mem::replace(&mut list.host, fresh) else {
            continue;
        };
        let earlier = std::mem::take(&mut list.earlier);
        let gate = std::mem::take(&mut list.gate);
        let uploads = std::mem::take(&mut *list.uploads.lock().unwrap_or_else(|e| e.into_inner()));
        let state = std::mem::take(&mut *list.state.lock().unwrap_or_else(|e| e.into_inner()));
        let single = earlier.is_empty() && gate.is_empty();
        let mut pieces: Vec<(Vec<ValueWait>, Detached)> = earlier
            .into_iter()
            .map(|part| {
                (
                    part.waits,
                    Detached {
                        host: part.host,
                        _uploads: Vec::new(),
                        _state: Default::default(),
                    },
                )
            })
            .collect();
        pieces.push((
            gate,
            Detached {
                host,
                _uploads: uploads,
                _state: state,
            },
        ));
        let mut last = None;
        for (waits, detached) in pieces {
            if !waits.is_empty() {
                parts.push((waits, Vec::new(), Vec::new()));
            }
            let entry = parts.len() - 1;
            let (_, taken, order) = &mut parts[entry];
            let place = taken.len();
            order.push(place);
            taken.push(detached);
            last = Some((entry, place));
        }
        seen.push((this, if single { last } else { None }));
    }
    // (The first entry is empty if the first list begins with a wait.)
    parts.retain(|(_, taken, _)| !taken.is_empty());
    parts
}

/// For the log line of `sized`: the classes of the idle host lists, and the
/// recordings cut at a wait so far ([`cut`]).
#[cfg(windows)]
fn idle_classes() -> Vec<u8> {
    IDLE.lock().unwrap_or_else(|e| e.into_inner()).classes.clone()
}

#[cfg(windows)]
fn cuts() -> u64 {
    CUTS.load(std::sync::atomic::Ordering::Relaxed)
}

/// What a submitted list is left when its host list is taken from it: a
/// new host list, closed (it is open, and the title's next call on its
/// list is a reset, which wants it closed); nothing with [`bare`], where
/// the lists submitted are ours and take one when their next recording
/// begins (`thin::back_list`). Not even that if no host list can be made.
#[cfg(windows)]
fn closed_fresh() -> Option<Option<crate::host::HostList>> {
    if bare() {
        return Some(None);
    }
    let fresh = fresh_list()?;
    fresh.close();
    Some(Some(fresh))
}

/// Takes the host sides of submitted lists (each once, however often the
/// submission names it) and leaves each list a new, closed host list for
/// its next reset: what was taken, and which of them run in what order.
#[cfg(windows)]
pub(crate) fn detach(lists: &[This]) -> (Vec<Detached>, Vec<usize>) {
    let mut taken: Vec<(This, Detached)> = Vec::new();
    let mut order = Vec::new();
    for &this in lists {
        if this.is_null() {
            continue;
        }
        if let Some(i) = taken.iter().position(|(t, _)| *t == this) {
            order.push(i);
            continue;
        }
        let Some(fresh) = closed_fresh() else {
            continue;
        };
        let list = this.cast_mut().cast::<List>();
        // SAFETY: one of our lists, closed and submitted: nothing records
        // into it until the title resets it.
        let (host, uploads, state) = unsafe {
            let Some(host) = std::mem::replace(&mut (*list).host, fresh) else {
                continue;
            };
            let uploads =
                std::mem::take(&mut *(*list).uploads.lock().unwrap_or_else(|e| e.into_inner()));
            let state =
                std::mem::take(&mut *(*list).state.lock().unwrap_or_else(|e| e.into_inner()));
            (host, uploads, state)
        };
        order.push(taken.len());
        taken.push((
            this,
            Detached {
                host,
                _uploads: uploads,
                _state: state,
            },
        ));
    }
    (taken.into_iter().map(|(_, d)| d).collect(), order)
}

pub(crate) extern "system" fn create_allocator(
    _: This,
    kind: u32,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    let allocator = Box::new(Allocator {
        object: Object::new(&ALLOCATOR_FUNCTIONS),
        kind,
    });
    object::hand_out(ALLOCATOR, allocator, iid, &ALLOCATOR_IIDS, out)
}

/// Lists start open, as in D3D12.
pub(crate) extern "system" fn create_list(
    _: This,
    _nodes: u32,
    kind: u32,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    new_list(kind, allocator, pipeline, iid, out)
}

/// The console's list creation: type, flags, node mask and barrier batch
/// size in a description.
#[repr(C)]
#[derive(Debug)]
pub(crate) struct ListDesc {
    kind: u32,
    flags: u32,
    nodes: u32,
    barrier_batch: u32,
}

pub(crate) extern "system" fn create_list_x(
    _: This,
    desc: *const ListDesc,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(?desc, "console command list");
    new_list(desc.kind, allocator, pipeline, iid, out)
}

/// `pipeline` is the list's initial pipeline (null: none), bound until the
/// title sets another, as after a reset.
fn new_list(
    kind: u32,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    tracing::debug!(kind, "command list");
    #[cfg(windows)]
    if thin::on() {
        let mut list = boxed(kind, pipeline, true, None);
        list.thin.begin(kind, pipeline);
        return object::hand_out(LIST, list, iid, &LIST_IIDS, out);
    }
    object::hand_out(LIST, boxed(kind, pipeline, false, None), iid, &LIST_IIDS, out)
}

/// A list; with `thin` one whose calls are written down (it has no host
/// list). `want`: the class its host list is taken by (`sized`), if any.
fn boxed(kind: u32, pipeline: This, thin: bool, want: Option<u8>) -> Box<List> {
    #[cfg(not(windows))]
    let _ = (thin, want);
    let list = Box::new(List {
        object: match (crate::device::newer(), thin) {
            (true, false) => Object::new(&NEWER_LIST_FUNCTIONS),
            (false, false) => Object::new(&LIST_FUNCTIONS),
            #[cfg(windows)]
            (true, true) => Object::new(&NEWER_THIN_FUNCTIONS),
            #[cfg(windows)]
            (false, true) => Object::new(&THIN_FUNCTIONS),
            #[cfg(not(windows))]
            _ => Object::new(&LIST_FUNCTIONS),
        },
        kind,
        put: [0; 5],
        reserved: [0; 64],
        graphics_root_headers: [0; 128],
        compute_root_headers: [0; 128],
        pipeline_shadow: [0; 8],
        newer: [0; 256],
        uploads: Default::default(),
        #[cfg(windows)]
        // Thin replay materialization also creates this box. Taking a list
        // already reset after GPU completion preserves its private budget
        // and allocators instead of bypassing the idle pool every replay.
        host: if thin { None } else if pool_on_create() { fresh_list_of(want) } else { new_host_list() },
        #[cfg(windows)]
        state: {
            let mut state = crate::draw::State::default();
            state.set_pipeline(pipeline);
            std::sync::Mutex::new(state)
        },
        #[cfg(windows)]
        earlier: Vec::new(),
        #[cfg(windows)]
        gate: Vec::new(),
        #[cfg(windows)]
        thin: Default::default(),
        #[cfg(windows)]
        recorded: 0,
    });
    #[cfg(not(windows))]
    let _ = pipeline;
    list
}

extern "system" fn allocator_query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    let found = object::is(iid, &ALLOCATOR_IIDS).then_some(this);
    object::answer(ALLOCATOR, iid, found, out)
}
extern "system" fn allocator_release(this: This) -> u32 {
    object::release_boxed::<Allocator>(this)
}
/// Nothing is recorded, so there is nothing to free.
extern "system" fn allocator_reset(_: This) -> HRESULT {
    S_OK
}

extern "system" fn list_query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(LIST, iid, object::is(iid, &LIST_IIDS).then_some(this), out)
}
extern "system" fn list_release(this: This) -> u32 {
    object::release_boxed::<List>(this)
}
extern "system" fn list_type(this: This) -> u32 {
    // SAFETY: `this` is one of our lists.
    unsafe { (*this.cast::<List>()).kind }
}
extern "system" fn close(this: This) -> HRESULT {
    let _called = crate::timeline::span("the title's Close");
    #[cfg(windows)]
    if let Some(host) = host_list(this) {
        host.close();
    }
    S_OK
}
extern "system" fn reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    let _called = crate::timeline::span("the title's list Reset");
    // A wait recorded and never submitted goes with the recording.
    VALUE_WAITS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|&(list, _)| list != this as usize);
    // Every submission of the list has run (submissions are waited for).
    // SAFETY: the title passes one of our lists.
    let uploads = unsafe { &(*this.cast::<List>()).uploads };
    uploads.lock().unwrap_or_else(|e| e.into_inner()).clear();
    // The parts of a recording that was cut and never submitted go with it
    // (a submission takes the parts it runs).
    #[cfg(windows)]
    {
        // SAFETY: the title passes one of our lists, and neither records
        // into it nor submits it during its reset.
        let list = unsafe { &mut *this.cast_mut().cast::<List>() };
        list.earlier.clear();
        list.gate.clear();
    }
    #[cfg(windows)]
    with_state(this, |host, state| {
        host.reset();
        state.reset(pipeline);
    });
    crate::pipeline::bound(pipeline);
    #[cfg(not(windows))]
    let _ = this;
    S_OK
}

/// A resource barrier as titles pass it: type, flags, then a resource and
/// either a subresource and two states (transition) or a second resource
/// (aliasing). The same layout as the host's.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Barrier {
    kind: u32,
    flags: u32,
    first: This,
    second: u64,
    last: u64,
}

/// Whether the host textures that aliasing and unordered access barriers
/// name are held by the list until its reset (`VICTORY_BARRIER_KEEP=0`:
/// not, as before). The barrier names them by their raw pointer, and a
/// title texture released between the barrier and the list's submission
/// let its host copy or twin go with it (larpcity/larp#4011,
/// lobomfz/VIctory-xmem 449b1e12).
#[cfg(windows)]
fn barrier_keep() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_BARRIER_KEEP").is_none_or(|v| v != "0");
        if !on {
            tracing::warn!("VICTORY_BARRIER_KEEP=0: the textures aliasing and unordered access barriers name are not held by their list");
        }
        on
    })
}

/// A host texture a barrier names: its pointer, and with
/// [`barrier_keep`] the texture, for the list to hold.
#[cfg(windows)]
type Named = (This, Option<std::sync::Arc<crate::resource::HostTexture>>);

/// The barrier on host resources, or `None` if it names a resource the host
/// GPU does not have (buffers so far). The host textures it names by
/// pointer go into `held` once every one of them is found.
#[cfg(windows)]
fn host_barrier(
    list: &crate::host::HostList,
    b: &Barrier,
    held: &mut Vec<std::sync::Arc<crate::resource::HostTexture>>,
) -> Option<Barrier> {
    use windows::core::Interface;
    let keep = barrier_keep();
    let raw = |t: &windows::Win32::Graphics::Direct3D12::ID3D12Resource| -> This { t.as_raw().cast_const().cast() };
    let host = |r: This| -> Option<Named> {
        if keep {
            let copy = crate::resource::host_copy(r)?;
            Some((raw(&copy.texture), Some(copy)))
        } else {
            crate::resource::host_resource(r).map(|h| (raw(h), None))
        }
    };
    match b.kind {
        0 => {
            // A split barrier's first half: its second half transitions.
            const BEGIN_ONLY: u32 = 1;
            if b.flags & BEGIN_ONLY != 0 {
                return None;
            }
            // shortcut: whole resources, from the state the list tracked
            // (`HostList::transition`); subresources are not told apart.
            // (The list's states hold the texture.)
            let wanted = crate::host::texture_state(b.last as u32);
            let (texture, before) = list.transition(b.first, wanted)?;
            Some(Barrier {
                kind: 0,
                flags: 0,
                first: texture.as_raw().cast_const().cast(),
                second: 0xffff_ffff | (u64::from(before) << 32),
                last: u64::from(crate::host::legal_state(texture, wanted)),
            })
        }
        1 => {
            let first = if b.first.is_null() {
                (b.first, None)
            } else {
                host(b.first)?
            };
            let second = if b.second == 0 {
                (std::ptr::null(), None)
            } else {
                host(b.second as This)?
            };
            held.extend(first.1.into_iter().chain(second.1));
            Some(Barrier {
                first: first.0,
                second: second.0 as u64,
                ..*b
            })
        }
        2 => {
            let first = if b.first.is_null() {
                (b.first, None)
            } else {
                // A depth texture's unordered access is its colour twin's
                // (the host gives the depth texture none): the barrier is
                // on the texture shaders write.
                let twin = if keep {
                    crate::resource::twin(b.first).map(|t| (raw(&t.colour.texture), Some(t.colour.clone())))
                } else {
                    crate::resource::twin_resource(b.first).map(|t| (raw(t), None))
                };
                match twin {
                    Some(twin) => twin,
                    None => host(b.first)?,
                }
            };
            held.extend(first.1);
            Some(Barrier { first: first.0, ..*b })
        }
        _ => None,
    }
}

/// An unordered access barrier on every resource: earlier shader writes
/// finish before later work reads or writes.
const UAV_BARRIER: Barrier = Barrier {
    kind: 2,
    flags: 0,
    first: std::ptr::null(),
    second: 0,
    last: 0,
};

/// Whether a title barrier is a state change that waits for no write: the
/// first half of a split one (its second half changes the state), or one
/// between reading states (the console's own bits left out; the common
/// state, and any state that may write, wait).
#[cfg(windows)]
fn between_reads(b: &Barrier) -> bool {
    const BEGIN_ONLY: u32 = 1;
    // Vertex and constant buffer, index buffer, depth read, shader
    // resource (both), indirect argument, copy and resolve source.
    const READS: u32 = 0x1 | 0x2 | 0x20 | 0x40 | 0x80 | 0x200 | 0x800 | 0x2000;
    if b.kind != 0 {
        return false;
    }
    if b.flags & BEGIN_ONLY != 0 {
        return true;
    }
    let before = crate::host::pc_state((b.second >> 32) as u32);
    let after = crate::host::pc_state(b.last as u32);
    before != 0 && after != 0 && (before | after) & !READS == 0
}

/// Returns the console's barrier "actions" (none).
extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    #[cfg(windows)]
    if let Some(list) = host_list(this)
        && !barriers.is_null()
    {
        if count > 0 {
            with_state(this, |_, state| state.synced());
        }
        // SAFETY: the title passes `count` barriers.
        let barriers = unsafe { std::slice::from_raw_parts(barriers, count as usize) };
        let mut held = Vec::new();
        let mut host: Vec<Barrier> = barriers
            .iter()
            .filter_map(|b| host_barrier(list, b, &mut held))
            .collect();
        // An unordered access barrier on a depth texture with a stencil
        // plane also waits for the writes to its depth plane's twin
        // (trustno1-coder/VIctory-NVIDIA#2049, Rixnei's 5055c401).
        for b in barriers {
            if b.kind != 2 || b.first.is_null() {
                continue;
            }
            use windows::core::Interface;
            if barrier_keep() {
                if let Some(plane) = crate::resource::twin(b.first).and_then(|t| t.plane.clone()) {
                    host.push(Barrier { first: plane.texture.as_raw().cast_const().cast(), ..*b });
                    held.push(plane);
                }
            } else if let Some(plane) = crate::resource::twin_plane_resource(b.first) {
                host.push(Barrier { first: plane.as_raw().cast_const().cast(), ..*b });
            }
        }
        list.hold_textures(held);
        // Buffers have host copies, not resources the barrier can name:
        // a barrier on one waits for every shader write before it. With
        // `VICTORY_NARROW_BARRIERS` (`crate::host::place`) not one from
        // reads to reads, nor the first half of a split one.
        let narrow = crate::host::place::narrow_buffers();
        let (mut waits, mut left_out) = (false, false);
        for b in barriers {
            if b.kind == 1 || b.first.is_null() || crate::resource::buffer_bytes(b.first).is_none() {
                continue;
            }
            if narrow && between_reads(b) {
                left_out = true;
                continue;
            }
            waits = true;
            break;
        }
        if waits {
            host.push(UAV_BARRIER);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::WaitsForBuffers, 1);
        } else if left_out {
            crate::host::place::NARROW_STATS[4].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if !host.is_empty() {
            use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_BARRIER;
            const _: () = assert!(size_of::<Barrier>() == size_of::<D3D12_RESOURCE_BARRIER>());
            // SAFETY: the same layout; resource pointers the list holds
            // (`held`; borrowed with `VICTORY_BARRIER_KEEP=0`), never
            // released through this slice.
            let host = unsafe {
                std::slice::from_raw_parts(
                    host.as_ptr().cast::<D3D12_RESOURCE_BARRIER>(),
                    host.len(),
                )
            };
            // SAFETY: an open list and live resources.
            unsafe { list.list.barriers(host) };
        }
    }
    0
}

/// Moves a title texture's host copy to `state` in the list, if needed.
#[cfg(windows)]
pub(crate) fn ensure_state(list: &crate::host::HostList, resource: This, state: u32) {
    use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES as State;
    if let Some((texture, before)) = list.transition(resource, state) {
        let state = crate::host::legal_state(texture, state);
        let barrier = crate::host::transition(texture, State(before as i32), State(state as i32));
        // SAFETY: an open list and a live texture (the list's states hold
        // it).
        unsafe { list.list.barriers(&[barrier]) };
    }
}

#[cfg(windows)]
const COPY_DEST: u32 = 0x400;
#[cfg(windows)]
const COPY_SOURCE: u32 = 0x800;

/// `len` bytes at `offset` of a title buffer, if they are inside it.
#[cfg(windows)]
fn buffer_range(buffer: This, offset: u64, len: u64) -> Option<*mut u8> {
    let (data, size) = crate::resource::buffer_bytes(buffer)?;
    let end = offset.checked_add(len)?;
    if end > size {
        tracing::warn!(offset, len, size, "copy outside its buffer");
        return None;
    }
    // SAFETY: inside the buffer, checked above.
    Some(unsafe { data.add(offset as usize) })
}

/// A copy of title memory that `list` records: on the card at its place in
/// the list ([`crate::host::HostList::place_copy`]), or at submission.
#[cfg(windows)]
fn buffer_copy(this: This, list: &crate::host::HostList, to: *mut u8, from: *const u8, len: usize) {
    if len == 0 {
        return;
    }
    if list.place_copy(to as usize, from as usize, len) {
        with_state(this, |_, state| state.copied());
    } else {
        list.defer_copy(to, from, len);
    }
}

/// Buffer to buffer: both are host memory, copied at submission.
extern "system" fn copy_buffer_region(
    this: This,
    dst: This,
    dst_offset: u64,
    src: This,
    src_offset: u64,
    len: u64,
) {
    #[cfg(windows)]
    if let Some(list) = host_list(this)
        && let Some(to) = buffer_range(dst, dst_offset, len)
        && let Some(from) = buffer_range(src, src_offset, len)
    {
        buffer_copy(this, list, to, from, len as usize);
    }
    #[cfg(not(windows))]
    let _ = (this, dst, dst_offset, src, src_offset, len);
}

/// Whether one of two resources is a target in a stand-in format and the
/// other is not ([`crate::resource::target_format`]): their texels differ
/// in size, so the host cannot copy between them (logged once).
#[cfg(windows)]
fn unlike(dst: This, src: This) -> bool {
    let unlike = crate::resource::stands_in(dst) != crate::resource::stands_in(src);
    if unlike {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(?dst, ?src, "copy between a stand-in target and title-format texels skipped")
        });
    }
    unlike
}

/// A texture's shape for [`clip_to_destination`]: its DXGI format,
/// width, height, depth or array size, levels and whether it is 3D.
#[derive(Clone, Copy, Debug)]
struct Shape {
    format: u32,
    width: u64,
    height: u32,
    depth_or_array: u32,
    levels: u32,
    volume: bool,
}

impl Shape {
    /// The width, height and depth of subresource `sub`, in texels.
    fn level(&self, sub: u32) -> [u64; 3] {
        let level = sub % self.levels.max(1);
        let depth = if self.volume {
            (u64::from(self.depth_or_array) >> level).max(1)
        } else {
            1
        };
        [
            (self.width >> level).max(1),
            (u64::from(self.height) >> level).max(1),
            depth,
        ]
    }
}

/// The source box of a texture to texture copy of `source`'s subresource
/// `src_sub` (`source_box`, `None` for all of it) into `destination`'s
/// `dst_sub` at `at`, cut to what fits that level: `Some(None)` when it
/// fits as it is, `Some(Some(box))` cut, `None` when nothing fits. Sizes
/// are compared in elements (blocks of a block-compressed format, texels
/// of another), as the host copies between a compressed format and an
/// uncompressed one of the block's size: one texel to one block.
///
/// The title compresses its baked decorations block by block into a 32x32
/// R32G32_UINT (BC1) or R32G32B32A32_UINT (BC3, BC7) scratch texture for
/// every level of the result and copies the whole scratch, with no box,
/// into each level of the block-compressed texture, the 16x16, 8x8, 4x4
/// and 2x2 block levels too. The console cuts such a copy to the
/// destination; the host's is then invalid and those levels kept whatever
/// title memory held when the texture was first uploaded: a colour that
/// differs from run to run where a character's skin is seen from a few
/// metres (`VICTORY_COPY_CLIP=0`: passed on whole, as before). After
/// MJ26gaming 73774182.
fn clip_to_destination(
    destination: Shape,
    dst_sub: u32,
    at: [u32; 3],
    source: Shape,
    src_sub: u32,
    source_box: Option<[u32; 6]>,
) -> Option<Option<[u32; 6]>> {
    let (Some((_, to_block)), Some((_, from_block))) = (
        crate::resource::element(destination.format),
        crate::resource::element(source.format),
    ) else {
        return Some(source_box);
    };
    let to_level = destination.level(dst_sub);
    let from_level = source.level(src_sub);
    // (Depth is never in blocks.)
    let to_blocks = [to_block, to_block, 1];
    let from_blocks = [from_block, from_block, 1];
    let whole = [
        0,
        0,
        0,
        from_level[0] as u32,
        from_level[1] as u32,
        from_level[2] as u32,
    ];
    let given = source_box.unwrap_or(whole);
    let mut cut = given;
    for axis in 0..3 {
        // Elements of the destination level from the corner on.
        let room = to_level[axis]
            .div_ceil(to_blocks[axis])
            .saturating_sub(u64::from(at[axis]) / to_blocks[axis]);
        if room == 0 {
            return None;
        }
        let (start, end) = (u64::from(given[axis]), u64::from(given[axis + 3]));
        let elements = end.saturating_sub(start).div_ceil(from_blocks[axis]);
        if elements > room {
            // The source's own level edge stays the end where it comes first
            // (a block-compressed level smaller than a block).
            cut[axis + 3] = (start + room * from_blocks[axis]).min(from_level[axis]) as u32;
        }
    }
    Some((cut != given).then_some(cut).or(source_box))
}

/// Texture to texture copies cut to their destination level
/// ([`clip_to_destination`]) and those left out because nothing of them
/// fit, since the start.
#[cfg(windows)]
pub(crate) static CLIPPED_COPIES: [std::sync::atomic::AtomicU64; 2] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

/// Copies left out because both sides were one host texture
/// ([`copy_resource`], [`copy_texture_region`]), since the start.
#[cfg(windows)]
pub(crate) static SELF_COPIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

extern "system" fn copy_resource(this: This, dst: This, src: This) {
    #[cfg(windows)]
    {
        let Some(list) = host_list(this) else {
            return;
        };
        if let (Some(to), Some(from)) = (
            crate::resource::host_resource(dst),
            crate::resource::host_resource(src),
        ) {
            if unlike(dst, src) {
                return;
            }
            // Two title textures over the same memory have one host
            // texture between them: the copy would be of that texture onto
            // itself, which the host does not allow, and it would change
            // nothing. It was recorded all the same, with the texture left
            // in the source state as the copy's destination (run 205's
            // debug layer: "CopyResource with its destination in the
            // COPY_SOURCE state", 37 times, a 2560x1440 depth texture).
            // Only the two state changes and the copy are left out: what
            // is noted of the textures stays as it was. After
            // triippywhale 6e502b3b.
            let same = windows::core::Interface::as_raw(to) == windows::core::Interface::as_raw(from);
            // A source the title fills itself is uploaded first (upstream
            // PR #671): a copy read whatever the host texture held.
            if crate::texture::title_written(from) {
                crate::texture::upload(list, src, from);
            }
            // Depth textures shaders also write: what they wrote, first.
            list.twin_use(dst, false, true);
            list.twin_use(src, false, false);
            // A destination made level by level gets its levels' memory
            // ahead of this list (`crate::tiles`).
            crate::texture::card_writes(list, dst, to, None);
            crate::texture::copied_into(list, dst);
            if same {
                SELF_COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| {
                    tracing::info!(
                        ?dst,
                        ?src,
                        "a copy between two title textures that share one host texture is left out: the first one"
                    );
                });
                return;
            }
            ensure_state(list, dst, COPY_DEST);
            ensure_state(list, src, COPY_SOURCE);
            #[cfg(feature = "diagnostics")]
            list.note_op(|| format!("copy resource {src:?} to {dst:?}"));
            // SAFETY: an open list and live textures.
            unsafe { list.list.CopyResource(to, from) };
        } else if let (Some((to, a)), Some((from, b))) = (
            crate::resource::buffer_bytes(dst),
            crate::resource::buffer_bytes(src),
        ) {
            buffer_copy(this, list, to, from, a.min(b) as usize);
        }
    }
    #[cfg(not(windows))]
    let _ = (this, dst, src);
}

extern "system" fn copy_resource_x(this: This, dst: This, src: This, _flags: u32) {
    copy_resource(this, dst, src);
}

/// A copy location as titles pass it, laid out as the host's: a resource,
/// then a subresource index (type 0) or a placed footprint (type 1).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CopyLocation {
    resource: This,
    kind: u32,
    footprint: crate::resource::PlacedFootprint,
}

/// Texture to texture on the GPU; buffer to texture through an upload
/// buffer filled at submission. Texture to buffer (read back) is not done
/// yet.
extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    #[cfg(windows)]
    {
        use windows::Win32::Graphics::Direct3D12::{D3D12_BOX, D3D12_TEXTURE_COPY_LOCATION};
        use windows::core::Interface;
        const FOOTPRINT: u32 = 1;
        // SAFETY: the title passes both locations (null is tolerated).
        let (Some(list), Some(&dst), Some(&src)) =
            (host_list(this), unsafe { dst.as_ref() }, unsafe {
                src.as_ref()
            })
        else {
            return;
        };
        let Some(to) = crate::resource::host_resource(dst.resource) else {
            // Texture to buffer: a read back. The list copies the texels
            // into a host buffer of ours; once it has run they go to the
            // title's buffer (`HostList::defer_read_back`).
            // The title reads two tiny float targets back every frame (5x1
            // and 1x1 RGBA32F, 80 and 16 bytes: run 90), and read a buffer
            // nobody wrote. `VICTORY_READ_BACK=0` leaves them unmade, as
            // before.
            static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let made = read_back(list, dst, x, y, z, src, source_box);
            if n <= 16 || n.is_multiple_of(4096) || made.is_err() {
                static REFUSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                if made.is_err() && REFUSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 16 {
                    return;
                }
                let source = crate::resource::host_resource(src.resource).map(|r| {
                    // SAFETY: a live resource.
                    let d = unsafe { r.GetDesc() };
                    format!("{}x{} f{} mips {}", d.Width, d.Height, d.Format.0, d.MipLevels)
                });
                tracing::info!(
                    copies = n,
                    made = ?made,
                    source = ?source,
                    source_kind = src.kind,
                    destination_kind = dst.kind,
                    destination_offset = dst.footprint.offset,
                    destination_bytes = ?dst.footprint.bytes(),
                    "a texture to buffer copy (a read back)"
                );
            }
            return;
        };
        if unlike(dst.resource, src.resource) {
            return;
        }
        let mut from = src;
        // Both sides are the same subresource of one host texture (set below).
        let mut same = false;
        // The source texture's host description, for `clip_to_destination`.
        let mut source_desc = None;
        let _upload; // keeps the source alive while this call records it
        #[cfg(feature = "diagnostics")]
        let mut read = None;
        if src.kind == FOOTPRINT {
            let (Some(host), Some(bytes)) = (crate::host::host(), src.footprint.bytes()) else {
                return;
            };
            let Some(data) = buffer_range(src.resource, src.footprint.offset, bytes) else {
                return;
            };
            let buffer = match list.place_source(data as usize, bytes as usize) {
                // What shaders wrote to it, at this place of the list.
                Some(buffer) => buffer,
                None => {
                    let Some((buffer, staging)) = list.upload(host, bytes) else {
                        return;
                    };
                    // The list owns this mapped D3D12 upload buffer. Wine can
                    // report its address as MEM_FREE, so use the host-upload
                    // path.
                    list.defer_fill_buffer(&buffer, staging, data, bytes as usize);
                    buffer
                }
            };
            from.resource = buffer.as_raw().cast_const().cast();
            from.footprint.offset = 0;
            #[cfg(feature = "diagnostics")]
            {
                // SAFETY: a live buffer.
                read = Some((unsafe { buffer.GetGPUVirtualAddress() }, bytes));
            }
            _upload = buffer;
        } else {
            let Some(texture) = crate::resource::host_resource(src.resource) else {
                return;
            };
            // The same subresource of one host texture on both sides (two
            // title textures over one memory): not a copy the host allows.
            // The states and the copy are left out below; the rest is
            // noted as before.
            same = texture.as_raw() == to.as_raw()
                && src.kind != FOOTPRINT
                && dst.kind != FOOTPRINT
                && src.footprint.offset as u32 == dst.footprint.offset as u32;
            list.twin_use(src.resource, false, false);
            if crate::texture::title_written(texture) {
                crate::texture::upload(list, src.resource, texture);
            }
            if !same {
                ensure_state(list, src.resource, COPY_SOURCE);
            }
            if dst.kind != FOOTPRINT && crate::toggled!("VICTORY_COPY_CLIP") {
                // SAFETY: a live resource.
                source_desc = Some(unsafe { texture.GetDesc() });
            }
            from.resource = texture.as_raw().cast_const().cast();
        }
        // A depth texture shaders also write: what they wrote, first (the
        // source above too).
        list.twin_use(dst.resource, false, true);
        // The first copy into a texture of the title's: what it does not
        // write is zeros, as in a texture that was an allocation of its own
        // (`VICTORY_COPY_OVER_TITLE=title`: what title memory holds, which
        // may be another texture's: specks on the waitress's forehead were
        // left in run n04). (The host
        // copy is cut from a block and held whatever lay there, and no
        // upload is made once a copy wrote it: the atlas the title copies
        // its baked decorations into, a 2048x2048 BC3 texture of which a
        // bake writes 256x256 at most, was drawn over a character's face
        // with other textures' bytes wherever nothing was baked, runs n01 and
        // textures-1.)
        static OVER: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
        let over = *OVER.get_or_init(|| match std::env::var("VICTORY_COPY_OVER_TITLE").as_deref() {
            Ok("0") => 0,
            Ok("title") => 1,
            _ => 2,
        });
        if over != 0 && crate::texture::title_written(to) && !crate::texture::host_wrote(dst.resource as usize) {
            // One a list uploaded, or a draw sampled, holds the title's.
            if over == 2 && !list.used(dst.resource as usize) && !crate::texture::is_staged(dst.resource) {
                if let Some(host) = crate::host::host() {
                    ensure_state(list, dst.resource, COPY_DEST);
                    let _ = list.first_use(dst.resource as usize);
                    crate::texture::zeros(list, host, to);
                }
            } else {
                crate::texture::upload(list, dst.resource, to);
            }
            // (Done before the title's copy writes over it.)
            if list.used(dst.resource as usize) {
                ensure_state(list, dst.resource, COPY_SOURCE);
            }
        }
        // A destination made level by level gets the level's memory ahead
        // of this list (`crate::tiles`): the title's bake copies each level
        // of its result into a block-compressed texture of that kind, and
        // a copy into a level without memory is dropped.
        crate::texture::card_writes(list, dst.resource, to, Some(dst.footprint.offset as u32));
        crate::texture::copied_into(list, dst.resource);
        if same {
            SELF_COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        ensure_state(list, dst.resource, COPY_DEST);
        let mut to_location = dst;
        to_location.resource = to.as_raw().cast_const().cast();
        let mut host_box = (!source_box.is_null()).then(|| source_box.cast::<D3D12_BOX>());
        // A region larger than the destination level, cut to it
        // (`clip_to_destination`); the cut box lives until the copy is
        // recorded.
        let mut cut_box = None;
        if let Some(from_desc) = source_desc {
            use windows::Win32::Graphics::Direct3D12::{
                D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE3D,
            };
            let shape = |d: &D3D12_RESOURCE_DESC| Shape {
                format: d.Format.0 as u32,
                width: d.Width,
                height: d.Height,
                depth_or_array: u32::from(d.DepthOrArraySize),
                levels: u32::from(d.MipLevels),
                volume: d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D,
            };
            // SAFETY: a live texture; the box is the title's or null.
            let (to_desc, given) = unsafe {
                (
                    to.GetDesc(),
                    host_box.map(|b| b.cast::<[u32; 6]>().read_unaligned()),
                )
            };
            let clipped = clip_to_destination(
                shape(&to_desc),
                dst.footprint.offset as u32,
                [x, y, z],
                shape(&from_desc),
                src.footprint.offset as u32,
                given,
            );
            let counted = |i: usize| {
                let n = CLIPPED_COPIES[i].fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                if n <= 8 || n.is_power_of_two() {
                    tracing::info!(
                        copies = n,
                        destination = format_args!(
                            "{}x{} f{} sub {}",
                            to_desc.Width,
                            to_desc.Height,
                            to_desc.Format.0,
                            dst.footprint.offset as u32
                        ),
                        at = ?[x, y, z],
                        source = format_args!(
                            "{}x{} f{} sub {}",
                            from_desc.Width,
                            from_desc.Height,
                            from_desc.Format.0,
                            src.footprint.offset as u32
                        ),
                        given = ?given,
                        cut = ?clipped,
                        "a texture copy larger than its destination level was {}",
                        if i == 0 { "cut to it" } else { "left out: nothing of it fits" }
                    );
                }
            };
            match clipped {
                None => {
                    counted(1);
                    return;
                }
                Some(Some(b)) if Some(b) != given => {
                    counted(0);
                    cut_box = Some(b);
                }
                _ => {}
            }
        }
        if let Some(b) = &cut_box {
            host_box = Some(std::ptr::from_ref(b).cast::<D3D12_BOX>());
        }
        #[cfg(feature = "diagnostics")]
        {
            let text = || {
                // SAFETY: a live texture; the box is the title's or null.
                let (d, b) = unsafe { (to.GetDesc(), host_box.map(|b| *b)) };
                format!(
                    "copy to {:?} {}x{} f{} sub/kind {} at {x},{y},{z} from {:?} kind {} footprint {:?} box {b:?}",
                    dst.resource,
                    d.Width,
                    d.Height,
                    d.Format.0,
                    dst.kind,
                    src.resource,
                    src.kind,
                    (src.kind == FOOTPRINT).then_some(src.footprint)
                )
            };
            match read {
                Some(range) => list.note_read(text, range),
                None => list.note_op(text),
            }
        }
        const _: () =
            assert!(size_of::<CopyLocation>() == size_of::<D3D12_TEXTURE_COPY_LOCATION>());
        // SAFETY: an open list; both locations in the host's layout, naming
        // live resources; the box is the title's (same layout).
        unsafe {
            list.list.CopyTextureRegion(
                (&raw const to_location).cast(),
                x,
                y,
                z,
                (&raw const from).cast(),
                host_box,
            )
        };
    }
    #[cfg(not(windows))]
    let _ = (this, dst, x, y, z, src, source_box);
}

/// Records a texture to buffer copy (a read back) of [`copy_texture_region`]
/// into `list`, or says why not.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)] // the method's own arguments
fn read_back(
    list: &crate::host::HostList,
    dst: CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: CopyLocation,
    source_box: *const [u32; 6],
) -> Result<(), &'static str> {
    use windows::Win32::Graphics::Direct3D12::D3D12_BOX;
    use windows::core::Interface;
    const FOOTPRINT: u32 = 1;
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_READ_BACK").is_none_or(|v| v != "0")) {
        return Err("switched off");
    }
    if dst.kind != FOOTPRINT || src.kind == FOOTPRINT {
        return Err("not a texture subresource into a placed footprint");
    }
    if (x, y, z) != (0, 0, 0) {
        return Err("a destination corner other than the footprint's");
    }
    let host = crate::host::host().ok_or("no host")?;
    let (footprint, [size, row, rows, pitch]) = dst.footprint.host_rows().ok_or("an unknown format")?;
    // The title's buffer holds every row at its own pitch.
    let bytes = pitch * (rows - 1) + row;
    let data = buffer_range(dst.resource, dst.footprint.offset, bytes).ok_or("a destination outside its buffer")?;
    let texture = crate::resource::host_resource(src.resource).ok_or("no host texture")?;
    let buffer = host.read_back_buffer(size).ok_or("no read-back buffer")?;
    // As a texture source of any copy: what shaders wrote to a depth twin
    // and what the title wrote itself first, then the state.
    list.twin_use(src.resource, false, false);
    if crate::texture::title_written(texture) {
        crate::texture::upload(list, src.resource, texture);
    }
    ensure_state(list, src.resource, COPY_SOURCE);
    let mut from = src;
    from.resource = texture.as_raw().cast_const().cast();
    let mut to = dst;
    to.resource = buffer.as_raw().cast_const().cast();
    to.footprint = footprint;
    let host_box = (!source_box.is_null()).then(|| source_box.cast::<D3D12_BOX>());
    #[cfg(feature = "diagnostics")]
    list.note_op(|| {
        format!(
            "read back of {:?} sub {} into buffer {:?}+{:#x}: {rows} rows of {row} bytes",
            src.resource, src.footprint.offset as u32, dst.resource, dst.footprint.offset
        )
    });
    // SAFETY: an open list; both locations in the host's layout (asserted
    // in `copy_texture_region`), naming a live texture and our buffer, which
    // the list keeps until it is reset; the box is the title's.
    unsafe {
        list.list
            .CopyTextureRegion((&raw const to).cast(), 0, 0, 0, (&raw const from).cast(), host_box)
    };
    list.defer_read_back(buffer, data, [row as usize, rows as usize, pitch as usize]);
    Ok(())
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

extern "system" fn resolve(
    this: This,
    dst: This,
    dst_sub: u32,
    src: This,
    src_sub: u32,
    format: u32,
) {
    #[cfg(windows)]
    if let Some(list) = host_list(this)
        && let (Some(to), Some(from)) = (
            crate::resource::host_resource(dst),
            crate::resource::host_resource(src),
        )
    {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_RESOLVE_MODE_AVERAGE, ID3D12GraphicsCommandList1,
        };
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
        use windows::core::Interface;
        const RESOLVE_DEST: u32 = 0x1000;
        const RESOLVE_SOURCE: u32 = 0x2000;
        if unlike(dst, src) {
            return;
        }
        // Depth textures shaders also write: what they wrote, first.
        list.twin_use(dst, false, true);
        list.twin_use(src, false, false);
        // As for a copy (`crate::tiles`).
        crate::texture::card_writes(list, dst, to, Some(dst_sub));
        ensure_state(list, dst, RESOLVE_DEST);
        ensure_state(list, src, RESOLVE_SOURCE);
        crate::texture::copied_into(list, dst);
        #[cfg(feature = "diagnostics")]
        list.note_op(|| format!("resolve {src:?} to {dst:?} format {format}"));
        // SAFETY: an open list and live textures; the region is inside both.
        unsafe {
            let (a, b) = (to.GetDesc(), from.GetDesc());
            let format = if crate::resource::stands_in(dst) { a.Format } else { DXGI_FORMAT(format as i32) };
            if (a.Width, a.Height) == (b.Width, b.Height) {
                list.list
                    .ResolveSubresource(to, dst_sub, from, src_sub, format);
            } else if let Ok(list1) = list.list.cast::<ID3D12GraphicsCommandList1>() {
                // The console clips a larger source to the destination.
                let rect = RECT {
                    left: 0,
                    top: 0,
                    right: a.Width.min(b.Width) as i32,
                    bottom: a.Height.min(b.Height) as i32,
                };
                list1.ResolveSubresourceRegion(
                    to,
                    dst_sub,
                    0,
                    0,
                    from,
                    src_sub,
                    Some(&rect),
                    format,
                    D3D12_RESOLVE_MODE_AVERAGE,
                );
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (this, dst, dst_sub, src, src_sub, format);
}

#[repr(C)]
pub(crate) struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

extern "system" fn clear_rtv(
    this: This,
    handle: u64,
    color: *const [f32; 4],
    count: u32,
    rects: *const Rect,
) {
    #[cfg(windows)]
    {
        let (Some(list), Some(record)) = (host_list(this), crate::descriptor::rtv_record(handle))
        else {
            return;
        };
        let (Some(texture), Some(host)) = (
            crate::resource::host_resource(record.resource),
            crate::host::host(),
        ) else {
            return;
        };
        // SAFETY: the title passes four floats (null is tolerated).
        let Some(color) = (unsafe { color.as_ref() }) else {
            return;
        };
        let rects = (count > 0 && !rects.is_null()).then(|| {
            // SAFETY: the title passes `count` rectangles, laid out as the host's.
            unsafe { std::slice::from_raw_parts(rects.cast(), count as usize) }
        });
        const RENDER_TARGET: u32 = 0x4;
        let rtv = host.rtv(Some(texture), record.desc().as_ref());
        // SAFETY: an open list, a fresh view of a live texture.
        unsafe {
            if let Some((_, before)) = list.transition(record.resource, RENDER_TARGET) {
                use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES as State;
                list.list.ResourceBarrier(&[crate::host::transition(
                    texture,
                    State(before as i32),
                    State(RENDER_TARGET as i32),
                )]);
            }
            list.list.ClearRenderTargetView(rtv, color, rects);
        }
        list.target_written(record.resource);
    }
    #[cfg(not(windows))]
    let _ = (this, handle, color, count, rects);
}

/// `ClearDepthStencilView(handle, flags, depth, stencil, count, rects)`;
/// flags: 1 depth, 2 stencil.
extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    #[cfg(windows)]
    {
        use windows::Win32::Graphics::Direct3D12::D3D12_CLEAR_FLAGS;
        let (Some(list), Some(record)) = (host_list(this), crate::descriptor::dsv_record(handle))
        else {
            return;
        };
        let (Some(texture), Some(host)) = (
            crate::resource::host_resource(record.resource),
            crate::host::host(),
        ) else {
            return;
        };
        let rects = (count > 0 && !rects.is_null()).then(|| {
            // SAFETY: the title passes `count` rectangles, laid out as the host's.
            unsafe { std::slice::from_raw_parts(rects.cast(), count as usize) }
        });
        const DEPTH_WRITE: u32 = 0x10;
        // A depth texture shaders also write: what they wrote, first (the
        // clear may be of one slice or of some rectangles).
        list.twin_use(record.resource, false, true);
        ensure_state(list, record.resource, DEPTH_WRITE);
        if crate::resource::depth_and_unordered(record.resource) {
            crate::resource::DEPTH_UNORDERED[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let dsv = host.dsv(texture, record.depth_desc().as_ref());
        // SAFETY: an open list, a fresh view of a live texture.
        unsafe {
            list.list
                .ClearDepthStencilView(dsv, D3D12_CLEAR_FLAGS(flags as i32 & 3), depth, stencil, rects)
        };
    }
    #[cfg(not(windows))]
    let _ = (this, handle, flags, depth, stencil, count, rects);
}

/// `CopyMemoryToMemoryX(destination, source, size, flags)`: GPU addresses
/// are title memory, copied at submission like buffer copies (if mapped).
extern "system" fn copy_memory(this: This, dst: u64, src: u64, len: u64, _flags: u32) {
    #[cfg(windows)]
    if let Some(list) = host_list(this)
        && dst != 0
        && src != 0
    {
        let len = len as usize;
        if list.place_copy(dst as usize, src as usize, len) {
            with_state(this, |_, state| state.copied());
            return;
        }
        list.defer(move || {
            if crate::texture::committed(src as *const u8, len)
                && crate::texture::committed(dst as *const u8, len)
            {
                // SAFETY: both ranges are committed title memory.
                unsafe { std::ptr::copy(src as *const u8, dst as *mut u8, len) };
            }
        });
    }
    #[cfg(not(windows))]
    let _ = (this, dst, src, len);
}

/// `DriverHintX(feature, value)`: no hints for the host.
extern "system" fn driver_hint(_: This, _feature: u64, _value: u64) -> u64 {
    0
}

/// `DispatchX(x, y, z, flags)`: a dispatch with console flags, of which the
/// host follows one: the counts are threads, not groups (`draw.rs`
/// `THREAD_DIMENSIONS`; the ray-tracing structure builder dispatches this way).
extern "system" fn dispatch_x(this: This, x: u32, y: u32, z: u32, flags: u32) {
    count_dispatch();
    #[cfg(windows)]
    with_state(this, |list, s| s.dispatch(list, x, y, z, flags));
    #[cfg(not(windows))]
    let _ = (this, x, y, z, flags);
}

/// `BeginQuery`/`EndQuery(heap, type, index)`: queries are answered when
/// resolved.
extern "system" fn query_mark(_: This, _heap: This, _kind: u32, _index: u32) {}

/// `ResolveQueryData(heap, type, first, count, buffer, offset)`: writes
/// each query's result into the buffer once the list has run. Timestamps
/// (type 2) are the GPU clock then; occlusion counts (0) say a million
/// samples passed and binary occlusion (1) visible, so nothing is culled
/// by a query.
/// shortcut: no query runs on the host GPU; results are plausible values,
/// not measured ones (time spans come out as the submission's length).
extern "system" fn resolve_queries(
    this: This,
    _heap: This,
    kind: u32,
    _first: u32,
    count: u32,
    buffer: This,
    offset: u64,
) {
    const OCCLUSION: u32 = 0;
    const BINARY: u32 = 1;
    const TIMESTAMP: u32 = 2;
    const PIPELINE_STATISTICS: u32 = 3;
    let Some((data, size)) = crate::resource::buffer_bytes(buffer) else {
        return;
    };
    let (what, bytes) = match kind {
        OCCLUSION => (Written::Value(1 << 20), 8),
        BINARY => (Written::Value(1), 8),
        TIMESTAMP => (Written::GpuTimestamp, 8),
        PIPELINE_STATISTICS => (Written::Value(0), 88),
        _ => (Written::Value(0), 16),
    };
    let Some(end) = offset.checked_add(u64::from(count) * bytes) else {
        return;
    };
    if end > size {
        return;
    }
    for i in 0..u64::from(count) {
        // Wider results are written as 8-byte pieces.
        for piece in 0..bytes / 8 {
            // SAFETY: inside the buffer, checked above.
            let at = unsafe { data.add((offset + i * bytes + piece * 8) as usize) };
            let what = if piece == 0 { what } else { Written::Value(0) };
            defer_write(this, at as u64, what, 8);
        }
    }
}

/// IUnknown 3, object 4, device child 1, allocator 2.
static ALLOCATOR_FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<ALLOCATOR, 24>());
    f[0] = allocator_query as *const ();
    f[2] = allocator_release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    f[8] = allocator_reset as *const (); // 0x40
    f[9] = object::ignore as *const (); // 0x48 allocation callback
    Table(f)
};

extern "system" fn set_pipeline(this: This, pipeline: This) {
    crate::pipeline::bound(pipeline);
    #[cfg(windows)]
    with_state(this, |_, state| state.set_pipeline(pipeline));
    #[cfg(not(windows))]
    let _ = this;
}

/// Pipeline syncs: waits for earlier work and cache flushes, at the top or
/// bottom of the pipe `(flags, control, address, size)`. The host orders
/// nothing between dispatches by itself: what shaders wrote is waited for
/// here as at the title's barriers (the ray-tracing structure builder has
/// no other wait between its stages).
/// (Arguments may be what earlier shaders wrote from here on:
/// `State::synced`.)
extern "system" fn sync(this: This, flags: u32, control: u32, address: u64, size: u64) {
    #[cfg(windows)]
    {
        with_state(this, |_, state| state.synced());
        if let Some(list) = host_list(this) {
            use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_BARRIER;
            #[cfg(feature = "diagnostics")]
            {
                // The shapes of the title's calls, each once.
                static SEEN: std::sync::Mutex<Vec<(u32, u32, bool)>> = std::sync::Mutex::new(Vec::new());
                let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
                let shape = (flags, control, address == 0);
                if seen.len() < 64 && !seen.contains(&shape) {
                    seen.push(shape);
                    tracing::info!(
                        flags = format_args!("{flags:#x}"),
                        control = format_args!("{control:#x}"),
                        address = format_args!("{address:#x}"),
                        size = format_args!("{size:#x}"),
                        "a pipeline sync"
                    );
                }
                crate::copystat::add(crate::copystat::C::WaitsForGroups, 1);
            }
            // SAFETY: the same layout; no resource named.
            let barrier = unsafe { std::mem::transmute::<Barrier, D3D12_RESOURCE_BARRIER>(UAV_BARRIER) };
            // SAFETY: an open list.
            unsafe { list.list.barriers(&[barrier]) };
        }
    }
    let _ = (this, flags, control, address, size);
}

/// Reset with console flags `(allocator, pipeline, flags)`; the flags only
/// tune the console's command memory.
extern "system" fn reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
    reset(this, allocator, pipeline)
}

#[cfg(windows)]
use crate::upload::Upload;

/// The memory of [`allocate_upload`] where no host GPU reads it by address.
#[cfg(not(windows))]
struct Upload(Vec<u8>);

#[cfg(not(windows))]
impl Upload {
    fn new(len: usize) -> Option<Upload> {
        Some(Upload(vec![0; len]))
    }
    fn start(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }
}

/// Newer lists' 0x4a0 `(size, alignment) -> pointer`: memory the list
/// owns until it is reset, which the CPU writes and the GPU reads at the
/// same address; null on failure. The title's BVH builder puts
/// its instance descriptions there (and wrote through our old
/// `E_NOTIMPL` as a pointer).
extern "system" fn allocate_upload(this: This, size: u64, alignment: u64) -> *mut u8 {
    let align = usize::try_from(alignment).unwrap_or(0).max(16);
    let Some(len) = usize::try_from(size).ok().and_then(|s| s.checked_add(align)) else {
        return std::ptr::null_mut();
    };
    if this.is_null() || !align.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let Some(mut block) = Upload::new(len) else {
        return std::ptr::null_mut();
    };
    let start = block.start();
    // SAFETY: the offset is below `align`, so `size` bytes fit after it.
    let at = unsafe { start.add(start.align_offset(align)) };
    // SAFETY: the title passes one of our lists.
    let uploads = unsafe { &(*this.cast::<List>()).uploads };
    uploads.lock().unwrap_or_else(|e| e.into_inner()).push(block);
    at
}

/// Draw state the host has no use for (root signatures: ours come with
/// the pipeline; depth order and shading rate hints): any arguments,
/// nothing returned.
extern "system" fn ignored_state(_: This) {}

/// The title's draw state (decision 0007, step 3), kept for its draws or
/// set on the host list at once. Without a host GPU these do nothing.
#[cfg(windows)]
mod state {
    use super::{This, with_state};
    use crate::draw::{IndexView, VertexView};
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

    /// `count` items at `items`, or none.
    fn items<'a, T>(items: *const T, count: u32) -> &'a [T] {
        if items.is_null() || count == 0 {
            return &[];
        }
        // SAFETY: the title passes `count` items.
        unsafe { std::slice::from_raw_parts(items, count as usize) }
    }

    pub(super) extern "system" fn topology(this: This, topology: u32) {
        with_state(this, |list, s| s.set_topology(list, topology));
    }
    pub(super) extern "system" fn viewports(
        this: This,
        count: u32,
        viewports: *const D3D12_VIEWPORT,
    ) {
        // (Through the draw state, which keeps them for the host list
        // that continues this one after a cut: `State::replay`.)
        with_state(this, |list, s| s.set_viewports(list, items(viewports, count)));
    }
    pub(super) extern "system" fn scissors(this: This, count: u32, rects: *const RECT) {
        with_state(this, |list, s| s.set_scissors(list, items(rects, count)));
    }
    pub(super) extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
        with_state(this, |list, s| {
            // SAFETY: the title passes four floats or null.
            s.set_blend_factor(list, unsafe { factor.as_ref() })
        });
    }
    pub(super) extern "system" fn stencil_ref(this: This, reference: u32) {
        with_state(this, |list, s| s.set_stencil_ref(list, reference));
    }
    pub(super) extern "system" fn depth_bounds(this: This, min: f32, max: f32) {
        with_state(this, |list, s| s.set_depth_bounds(list, min, max));
    }
    pub(super) extern "system" fn heaps(this: This, count: u32, heaps: *const This) {
        with_state(this, |_, s| s.set_heaps(items(heaps, count)));
    }
    pub(super) extern "system" fn compute_table(this: This, slot: u32, handle: u64) {
        with_state(this, |_, s| s.set_table(true, slot, handle));
    }
    pub(super) extern "system" fn graphics_table(this: This, slot: u32, handle: u64) {
        with_state(this, |_, s| s.set_table(false, slot, handle));
    }
    pub(super) extern "system" fn compute_constant(this: This, slot: u32, value: u32, offset: u32) {
        with_state(this, |_, s| s.set_constants(true, slot, &[value], offset));
    }
    pub(super) extern "system" fn graphics_constant(
        this: This,
        slot: u32,
        value: u32,
        offset: u32,
    ) {
        with_state(this, |_, s| s.set_constants(false, slot, &[value], offset));
    }
    pub(super) extern "system" fn compute_constants(
        this: This,
        slot: u32,
        count: u32,
        values: *const u32,
        offset: u32,
    ) {
        with_state(this, |_, s| {
            s.set_constants(true, slot, items(values, count), offset)
        });
    }
    pub(super) extern "system" fn graphics_constants(
        this: This,
        slot: u32,
        count: u32,
        values: *const u32,
        offset: u32,
    ) {
        with_state(this, |_, s| {
            s.set_constants(false, slot, items(values, count), offset)
        });
    }
    /// Root constant buffer, shader resource and unordered access views.
    pub(super) extern "system" fn compute_view(this: This, slot: u32, address: u64) {
        with_state(this, |_, s| s.set_view(true, slot, address));
    }
    pub(super) extern "system" fn graphics_view(this: This, slot: u32, address: u64) {
        with_state(this, |_, s| s.set_view(false, slot, address));
    }
    pub(super) extern "system" fn index_buffer(this: This, view: *const IndexView) {
        // SAFETY: the title passes a view or null.
        with_state(this, |_, s| s.set_index_buffer(unsafe { view.as_ref() }));
    }
    pub(super) extern "system" fn vertex_buffers(
        this: This,
        start: u32,
        count: u32,
        views: *const VertexView,
    ) {
        with_state(this, |_, s| {
            if views.is_null() {
                s.clear_vertex_buffers(start, count);
            } else {
                s.set_vertex_buffers(start, items(views, count));
            }
        });
    }
    /// `D3D12_SIMULTANEOUS_RENDER_TARGET_COUNT`: the most render targets one
    /// `OMSetRenderTargets` call names. D3D12 refuses more, and `thin::targets`
    /// already takes the count `min(8)`.
    pub(super) const RENDER_TARGETS: usize = 8;

    /// The render target handles of an `OMSetRenderTargets` call: the first
    /// [`RENDER_TARGETS`] of the title's array, or with one range that many
    /// following the first at the render target view size (128 bytes). A
    /// count past eight used to size a heap vector (`u32::MAX`: 32 GB, and a
    /// refused allocation aborts the process) and reach the host list, whose
    /// command D3D12 refuses (Darner e233b4d5). Counts past eight are logged
    /// at powers of two (`render targets past eight`).
    pub(super) fn target_handles(
        count: u32,
        handles: *const u64,
        one_range: i32,
        range: &mut [u64; RENDER_TARGETS],
    ) -> &[u64] {
        if count as usize > RENDER_TARGETS {
            static PAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = PAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n.is_power_of_two() {
                tracing::warn!(n, count, "render targets past eight: the first eight are bound");
            }
        }
        let count = (count as usize).min(RENDER_TARGETS);
        if one_range != 0 && !handles.is_null() {
            // SAFETY: the title passes the first handle.
            let first = unsafe { *handles };
            for (i, slot) in range[..count].iter_mut().enumerate() {
                *slot = first + 128 * i as u64;
            }
            &range[..count]
        } else {
            items(handles, count as u32)
        }
    }

    /// `(count, handles, one range, depth)`: with one range, the handles
    /// follow the first at the render target view size (128 bytes). At most
    /// [`RENDER_TARGETS`], as D3D12 takes (`target_handles`).
    pub(super) extern "system" fn targets(
        this: This,
        count: u32,
        handles: *const u64,
        one_range: i32,
        depth: *const u64,
    ) {
        let mut range = [0u64; RENDER_TARGETS];
        let handles = target_handles(count, handles, one_range, &mut range);
        // SAFETY: the title passes a handle or null.
        let depth = unsafe { depth.as_ref() }.copied().unwrap_or(0);
        with_state(this, |list, s| s.set_targets(list, handles, depth));
    }
    pub(super) extern "system" fn draw(
        this: This,
        vertices: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    ) {
        super::count_draw();
        with_state(this, |list, s| {
            s.draw(list, vertices, instances, first, first_instance)
        });
    }
    pub(super) extern "system" fn dispatch(this: This, x: u32, y: u32, z: u32) {
        super::count_dispatch();
        with_state(this, |list, s| s.dispatch(list, x, y, z, 0));
    }
    /// `DispatchMesh(x, y, z)` (the PC method of List6); the title's mesh
    /// programs take `x` groups only.
    pub(super) extern "system" fn dispatch_mesh(this: This, x: u32, y: u32, z: u32) {
        super::count_draw();
        if y * z != 1 {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(x, y, z, "a mesh dispatch with y or z groups"));
        }
        with_state(this, |list, s| s.dispatch_mesh(list, x));
    }
    /// `DispatchMeshX(x, flags, indirect arguments, payload)`.
    /// shortcut: dispatches whose group count is in GPU memory (indirect)
    /// are dropped; make them ExecuteIndirect when the title uses them.
    pub(super) extern "system" fn dispatch_mesh_x(
        this: This,
        x: u32,
        _flags: u64,
        indirect: u64,
        _payload: u64,
    ) {
        super::count_draw();
        if indirect != 0 {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("indirect mesh dispatches dropped"));
            return;
        }
        with_state(this, |list, s| s.dispatch_mesh(list, x));
    }
    pub(super) extern "system" fn draw_indexed(
        this: This,
        indices: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    ) {
        super::count_draw();
        with_state(this, |list, s| {
            s.draw_indexed(list, indices, instances, first, base, first_instance)
        });
    }
}

/// Without a host GPU every draw state call is ignored.
#[cfg(not(windows))]
mod state {
    pub(super) use super::dispatch;
    pub(super) use super::draw;
    pub(super) use super::draw as draw_indexed;
    pub(super) use super::draw as dispatch_mesh;
    pub(super) use super::draw as dispatch_mesh_x;
    pub(super) use super::ignored_state as blend_factor;
    pub(super) use super::ignored_state as compute_constant;
    pub(super) use super::ignored_state as compute_constants;
    pub(super) use super::ignored_state as compute_table;
    pub(super) use super::ignored_state as compute_view;
    pub(super) use super::ignored_state as graphics_constant;
    pub(super) use super::ignored_state as graphics_constants;
    pub(super) use super::ignored_state as graphics_table;
    pub(super) use super::ignored_state as graphics_view;
    pub(super) use super::ignored_state as heaps;
    pub(super) use super::ignored_state as index_buffer;
    pub(super) use super::ignored_state as scissors;
    pub(super) use super::ignored_state as stencil_ref;
    pub(super) use super::ignored_state as depth_bounds;
    pub(super) use super::ignored_state as targets;
    pub(super) use super::ignored_state as topology;
    pub(super) use super::ignored_state as vertex_buffers;
    pub(super) use super::ignored_state as viewports;
}

fn count_draw() {
    DRAWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    TOTALS[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Since the start, never reset (`crate::popwatch` takes the difference
/// between two presented frames): draws of any kind, dispatches, indirect
/// executions.
static TOTALS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// See [`TOTALS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn totals() -> [u64; 3] {
    TOTALS.each_ref().map(|t| t.load(std::sync::atomic::Ordering::Relaxed))
}

/// Draws of the kinds the host does not run yet (indirect, mesh), and
/// dispatches, counted per frame for the log.
/// shortcut: dropped until their shaders translate (decision 0007).
#[cfg(not(windows))]
extern "system" fn draw(_: This) {
    count_draw();
}

/// `ExecuteIndirect(signature, max count, arguments, offset, count buffer,
/// offset)`. The title's signatures (title+0x2479466, 2026-11-24)
/// hold one argument each: draw (stride 16), indexed draw (20), dispatch
/// (12), mesh dispatch (12), and the console's single-pass dispatch, type
/// 105 (stride 12: the three group counts; its flags live in the
/// signature, the title passes none), run as a plain dispatch. They run
/// through the host's indirect execution (`State::execute_indirect`).
/// shortcut: signatures that change root arguments are dropped (logged
/// once per signature).
extern "system" fn execute_indirect(
    this: This,
    signature: This,
    max: u32,
    arguments: This,
    offset: u64,
    count: This,
    count_offset: u64,
) {
    count_draw();
    TOTALS[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let Some((stride, args)) = crate::signature::layout(signature) else {
        return;
    };
    let address = crate::resource::buffer_bytes(arguments).map(|(p, _)| p as u64 + offset);
    let counter = crate::resource::buffer_bytes(count).map(|(p, _)| p as u64 + count_offset);
    let mut ran = false;
    #[cfg(windows)]
    if let ([[kind, ..]], Some(address)) = (args, address)
        && (count.is_null() || counter.is_some())
    {
        const DISPATCH: u32 = 2;
        const DISPATCH_SINGLE: u32 = 105;
        let kind = if *kind == DISPATCH_SINGLE { DISPATCH } else { *kind };
        with_state(this, |list, s| {
            ran = s.execute_indirect(list, (kind, stride, max), address, counter);
        });
    } else {
        #[cfg(all(windows, feature = "diagnostics"))]
        crate::pipeline::note_why(format!(
            "indirect signature {args:?}: arguments in a buffer {}, count in a buffer {}",
            address.is_some(),
            count.is_null() || counter.is_some()
        ));
    }
    if ran {
        return;
    }
    INDIRECT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    static SEEN: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains(&(signature as usize)) {
        seen.push(signature as usize);
        tracing::info!(
            stride,
            ?args,
            max,
            address = ?address.map(|a| format!("{a:#x}")),
            counted = !count.is_null(),
            "indirect execution dropped (first time for this signature)"
        );
    }
}

/// Indirect executions dropped since the last call.
pub(crate) fn take_indirect() -> u64 {
    INDIRECT.swap(0, std::sync::atomic::Ordering::Relaxed)
}
static INDIRECT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn count_dispatch() {
    DISPATCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    TOTALS[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}
#[cfg(not(windows))]
extern "system" fn dispatch(_: This) {
    count_dispatch();
}
static DRAWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DISPATCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Draws (any kind, mesh and indirect included) and compute dispatches
/// recorded since the last call.
pub(crate) fn take_counts() -> (u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (DRAWS.swap(0, Relaxed), DISPATCHES.swap(0, Relaxed))
}

/// A GPU wait for a memory value: the list's commands after it run when
/// the 32 or 64 bits at `address` compare as asked with `reference`, a
/// 32-bit value taken through its `mask` first.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ValueWait {
    address: u64,
    comparison: u32,
    reference: u64,
    wide: bool,
    mask: u32,
}

impl ValueWait {
    /// Whether the memory holds what is waited for now.
    /// shortcut: the comparison codes are taken to be the comparison
    /// functions' (1 never .. 8 always, value against reference); one not
    /// known counts as met, and so does memory that is not mapped.
    ///
    /// The value is read through the kernel, which reports memory that is
    /// not there instead of faulting (as the copies of title memory are
    /// read, `crate::host::copy_mapped`). Asking Windows first whether the
    /// memory is committed (`VirtualQuery`) walks the page tables to the
    /// end of the region: the title keeps these values in a 1.1 GB
    /// allocation (0xd00000000), where one question took about 8 ms, and a
    /// queue asks at every submission and every signal, for each queue that
    /// stands at a wait (the title has five queues). That was
    /// 1.0-2.2 s of every cutscene frame on the thread that submits (runs
    /// 36-49: "between its submissions ... kernel"; 47 of 110 looks at
    /// that thread in run 49 found it in this question).
    /// `VICTORY_WAIT_ASK=1` asks first, as before.
    pub(crate) fn met(&self) -> bool {
        #[cfg(all(windows, feature = "diagnostics"))]
        let started = crate::clock::Instant::now();
        let met = self.holds();
        #[cfg(all(windows, feature = "diagnostics"))]
        {
            use crate::copystat::{C, add};
            add(C::WaitChecks, 1);
            add(C::WaitCheckNs, started.elapsed().as_nanos() as u64);
        }
        met
    }

    fn holds(&self) -> bool {
        let bytes = if self.wide { 8 } else { 4 };
        if self.address == 0 {
            return true;
        }
        static ASK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *ASK.get_or_init(|| std::env::var_os("VICTORY_WAIT_ASK").is_some_and(|v| v == "1"))
            && !crate::texture::committed(self.address as *const u8, bytes)
        {
            return true;
        }
        // The low `bytes` bytes; the rest stays zero.
        let mut raw = [0u8; 8];
        if !crate::host::read_into(self.address as *const u8, &mut raw[..bytes]) {
            return true;
        }
        self.holds_for(u64::from_le_bytes(raw))
    }

    /// Where the value waited for is: address and bytes.
    #[cfg(windows)]
    pub(crate) fn place(&self) -> (usize, usize) {
        (self.address as usize, if self.wide { 8 } else { 4 })
    }

    /// Whether the wait is met with `value` at its address (its low half
    /// for a 32-bit wait).
    pub(crate) fn holds_for(&self, value: u64) -> bool {
        let (value, reference) = if self.wide {
            (value, self.reference)
        } else {
            (u64::from(value as u32 & self.mask), self.reference & 0xFFFF_FFFF)
        };
        match self.comparison {
            1 => false,
            2 => value < reference,
            3 => value == reference,
            4 => value <= reference,
            5 => value > reference,
            6 => value != reference,
            7 => value >= reference,
            _ => true,
        }
    }
}

/// The waits lists recorded since their last reset, by list.
static VALUE_WAITS: std::sync::Mutex<Vec<(usize, ValueWait)>> = std::sync::Mutex::new(Vec::new());

/// The waits of the submitted `lists` that are not met yet (taken from
/// them): what the console's GPU would stop at. The title orders work
/// between its queues this way (the title: the compute queue's
/// lighting passes wait for a value the graphics queue's depth pass writes
/// at the bottom of the pipe; run at once, they read a cleared depth
/// buffer and nothing was lit).
/// shortcut: a wait holds its whole list (and submission) back, not only
/// the commands after it.
pub(crate) fn unmet_waits(lists: &[This]) -> Vec<ValueWait> {
    let mut waits = VALUE_WAITS.lock().unwrap_or_else(|e| e.into_inner());
    let mut unmet = Vec::new();
    waits.retain(|&(list, wait)| {
        if !lists.iter().any(|&l| l as usize == list) {
            return true;
        }
        if !wait.met() {
            unmet.push(wait);
        }
        false
    });
    unmet
}

/// The waits each of the submitted `lists` recorded (taken from them),
/// met or not, at the list's first place in the submission.
#[cfg(windows)]
pub(crate) fn waits_by_list(lists: &[This]) -> Vec<Vec<ValueWait>> {
    let mut waits = VALUE_WAITS.lock().unwrap_or_else(|e| e.into_inner());
    let mut by = vec![Vec::new(); lists.len()];
    waits.retain(|&(list, wait)| {
        match lists.iter().position(|&l| l as usize == list) {
            Some(i) => {
                by[i].push(wait);
                false
            }
            None => true,
        }
    });
    by
}

fn wait_for(this: This, address: u64, comparison: u32, reference: u64, wide: bool, mask: u32) {
    let wait = ValueWait {
        address,
        comparison,
        reference,
        wide,
        mask,
    };
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 12 {
        tracing::info!(
            address = format_args!("{address:#x}"),
            comparison,
            reference,
            wide,
            mask = format_args!("{mask:#x}"),
            met = wait.met(),
            "a list waits for a memory value"
        );
    }
    #[cfg(all(windows, feature = "diagnostics"))]
    if let Some(host) = host_list(this) {
        crate::capture::op(std::ptr::from_ref(host) as usize, || {
            format!(
                "WAIT VALUE at {address:#x} comparison {comparison} reference {reference:#x} wide {wide} mask {mask:#x} met {}",
                wait.met()
            )
        });
    }
    // (Arguments may be what another queue's lists wrote from here on:
    // `State::synced`.)
    #[cfg(windows)]
    with_state(this, |_, state| state.synced());
    // The list is cut here, and the wait stands before what follows.
    #[cfg(windows)]
    if crate::queue::cuts() {
        cut(this, wait);
        return;
    }
    VALUE_WAITS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((this as usize, wait));
}
/// `Wait32BitValueX(address, comparison, reference, mask, flags)`: the
/// value read is taken through `mask` before it is compared (larp PR 259).
/// Waits whose mask is not all ones are counted in the log
/// (`a 32-bit wait with a mask`). `VICTORY_WAIT_MASK=0` leaves the mask out.
extern "system" fn wait_value(this: This, address: u64, comparison: u32, reference: u64, mask: u32, _flags: u32) {
    let mask = if crate::toggled!("VICTORY_WAIT_MASK") { mask } else { u32::MAX };
    if mask != u32::MAX {
        static MASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = MASKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::info!(n, mask = format_args!("{mask:#x}"), "a 32-bit wait with a mask");
        }
    }
    wait_for(this, address, comparison, reference, false, mask);
}
extern "system" fn wait_value64(this: This, address: u64, comparison: u32, reference: u64) {
    wait_for(this, address, comparison, reference, true, u32::MAX);
}

/// The title's barrier groups read as the PC's structures: a group of 16
/// bytes (kind, count, pointer); a global barrier of 16 bytes (kind 0), a
/// texture's of 64 (kind 1), a buffer's of 40 (kind 2), each beginning with
/// the work before and after and the accesses before and after, a texture's
/// with its layouts before and after next. `each` gets a barrier's kind and
/// those six words (the layouts 0 but for a texture). False if a group does
/// not look like one of these (the rest is not read).
fn each_barrier(count: u32, groups: *const u8, mut each: impl FnMut(u32, [u32; 6])) -> bool {
    if groups.is_null() {
        return false;
    }
    for g in 0..count as usize {
        // SAFETY: the title passes `count` groups.
        let (kind, barriers, first) = unsafe {
            let at = groups.add(16 * g);
            (at.cast::<u32>().read_unaligned(), at.add(4).cast::<u32>().read_unaligned(), at.add(8).cast::<usize>().read_unaligned())
        };
        let stride = match kind {
            0 => 16,
            1 => 64,
            2 => 40,
            _ => return false,
        };
        if barriers > 4096 || (barriers > 0 && first < 0x10000) {
            return false;
        }
        for b in 0..barriers as usize {
            // SAFETY: that many barriers of the kind's size, as the group says.
            let w = unsafe {
                let at = (first as *const u8).add(stride * b);
                let w: [u32; 4] = at.cast::<[u32; 4]>().read_unaligned();
                let layouts: [u32; 2] = if kind == 1 { at.add(16).cast::<[u32; 2]>().read_unaligned() } else { [0, 0] };
                [w[0], w[1], w[2], w[3], layouts[0], layouts[1]]
            };
            each(kind, w);
        }
    }
    true
}

/// Diagnostics (`VICTORY_BARRIER_GROUPS_LOG=1`, read here): what the title's
/// barrier groups ask for ([`each_barrier`]). Every 100,000 barriers the
/// commonest are logged, with how many calls named a barrier that waits for
/// a shader write (what stood before it was unordered access, or the common
/// access, which says nothing: the only ones the wait the host records for a
/// group is for) and of those the calls whose such barriers wait for compute
/// alone. Nothing changes in what is recorded.
///
/// In the title's first scene (run 50 of docs/linux-wine.md): 800 calls a
/// frame of four barriers each; a fifth of the calls name no such barrier,
/// one in twenty-five waits for compute by name, and the rest name every
/// shader stage on both sides, as the title does throughout.
#[cfg(all(windows, feature = "diagnostics"))]
fn count_groups(count: u32, groups: *const u8) {
    use std::collections::HashMap;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_BARRIER_ACCESS_NO_ACCESS, D3D12_BARRIER_ACCESS_UNORDERED_ACCESS, D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_SYNC_NONE,
    };
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_BARRIER_GROUPS_LOG").is_some_and(|v| v == "1")) || groups.is_null() {
        return;
    }
    /// Barriers by what they ask; then barriers, calls, calls with a barrier
    /// that waits for a shader write, those of them that wait for compute
    /// alone, and calls not all read.
    type Seen = (HashMap<[u32; 7], u64>, [u64; 5]);
    static SEEN: std::sync::Mutex<Option<Seen>> = std::sync::Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let (by, n) = seen.get_or_insert_with(Default::default);
    let (mut barriers, mut work) = (0u64, 0u32);
    let read = each_barrier(count, groups, |kind, w| {
        *by.entry([kind, w[0], w[1], w[2], w[3], w[4], w[5]]).or_default() += 1;
        barriers += 1;
        let (before, access) = (w[0], w[2]);
        if before != D3D12_BARRIER_SYNC_NONE.0 as u32
            && access != D3D12_BARRIER_ACCESS_NO_ACCESS.0 as u32
            && (access == 0 || access & D3D12_BARRIER_ACCESS_UNORDERED_ACCESS.0 as u32 != 0)
        {
            work |= before;
        }
    });
    n[0] += barriers;
    n[1] += 1;
    n[2] += u64::from(work != 0);
    n[3] += u64::from(work == D3D12_BARRIER_SYNC_COMPUTE_SHADING.0 as u32);
    n[4] += u64::from(!read);
    if n[0] >= 100_000 {
        let mut all: Vec<_> = by.drain().collect();
        all.sort_by_key(|&(_, count)| std::cmp::Reverse(count));
        tracing::info!(
            "the title's barrier groups (VICTORY_BARRIER_GROUPS_LOG): {} barriers in {} calls; {} calls with a barrier that waits for a shader write, {} of them for compute alone; {} calls not all read; {} kinds of barriers, the commonest follow",
            n[0], n[1], n[2], n[3], n[4], all.len()
        );
        for (k, count) in all.into_iter().take(24) {
            tracing::info!(
                "  {count} barriers: kind {} (0 global, 1 texture, 2 buffer), work before {:#x} after {:#x}, access before {:#x} after {:#x}, layout before {:#x} after {:#x}",
                k[0], k[1], k[2], k[3], k[4], k[5], k[6]
            );
        }
        *n = [0; 5];
    }
}

/// What a call of the title's barrier groups waits for, narrowed
/// (`VICTORY_NARROW_BARRIERS`'s `groups`, `crate::host::place`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GroupsWait {
    /// Nothing: each barrier is from reads to reads, or has nothing before
    /// it (or is the second half of a split one, the first having waited).
    Nothing,
    /// The work of these stages (a `D3D12_BARRIER_SYNC`) before all work
    /// after.
    Before(u32),
    /// Every earlier shader write, as before: what the groups name was not
    /// read.
    Whole,
}

impl GroupsWait {
    const NARROWED: u64 = 1 << 63;
    const WHOLE: u64 = 1 << 62;

    /// As a word of the thin lists' tape, apart from a call's group count.
    pub(crate) fn word(self) -> u64 {
        match self {
            Self::Nothing => Self::NARROWED,
            Self::Before(sync) => Self::NARROWED | u64::from(sync),
            Self::Whole => Self::NARROWED | Self::WHOLE,
        }
    }

    /// What [`Self::word`] made, or `None` for a group count.
    pub(crate) fn from_word(word: u64) -> Option<Self> {
        if word & Self::NARROWED == 0 {
            return None;
        }
        Some(match word as u32 {
            _ if word & Self::WHOLE != 0 => Self::Whole,
            0 => Self::Nothing,
            sync => Self::Before(sync),
        })
    }
}

/// Whether a barrier of the newer kind `(work before, access before,
/// after)` waits: unless it has no work before it (or is the second half of
/// a split barrier) or goes from reads to reads. The common access, no
/// access (a wait for the work alone) and any access that may write wait.
fn group_barrier_waits(before: u32, access_before: u32, access_after: u32) -> bool {
    const SPLIT: u32 = 0x8000_0000;
    const NO_ACCESS: u32 = 0x8000_0000;
    // Vertex, constant and index buffer, depth read, shader resource,
    // indirect argument, copy and resolve source, ray-tracing structure
    // read, shading rate source.
    const READS: u32 = 0x1 | 0x2 | 0x4 | 0x40 | 0x80 | 0x200 | 0x800 | 0x2000 | 0x4000 | 0x1_0000;
    if before & !SPLIT == 0 {
        return false;
    }
    let read = |a: u32| a != 0 && a != NO_ACCESS && a & !READS == 0;
    !(read(access_before) && read(access_after))
}

/// The stages a narrowed wait waits for: those the title names before its
/// barriers, and compute passes (ours that stand for title work, as the
/// clamps of indirect arguments); all where it names one the host does not
/// know.
fn group_sync(before: u32) -> u32 {
    const SPLIT: u32 = 0x8000_0000;
    // From all work (1) to copying ray-tracing structures, without video.
    const KNOWN: u32 = 0x0180_ffff;
    const ALL: u32 = 0x1;
    const COMPUTE_SHADING: u32 = 0x80;
    let before = before & !SPLIT;
    if before == 0 || before & !KNOWN != 0 || before & ALL != 0 {
        return ALL;
    }
    before | COMPUTE_SHADING
}

/// What a call of `count` barrier groups at `groups` waits for, narrowed.
pub(crate) fn groups_wait(count: u32, groups: *const u8) -> GroupsWait {
    if count > 256 {
        return GroupsWait::Whole;
    }
    let mut before = 0;
    let read = each_barrier(count, groups, |_, w| {
        if group_barrier_waits(w[0], w[2], w[3]) {
            before |= w[0];
        }
    });
    match (read, before) {
        (false, _) => GroupsWait::Whole,
        (true, 0) => GroupsWait::Nothing,
        (true, before) => GroupsWait::Before(group_sync(before)),
    }
}

/// Records what a call of barrier groups waits for, narrowed
/// ([`groups_wait`]): a global barrier of the newer kind from the stages it
/// names to all work, or the wait for every shader write where the device
/// takes none.
pub(crate) fn wait_groups(this: This, wait: GroupsWait) {
    #[cfg(windows)]
    {
        use crate::host::place::NARROW_STATS;
        use std::sync::atomic::Ordering::Relaxed;
        #[cfg(feature = "diagnostics")]
        if wait == GroupsWait::Whole {
            crate::copystat::add(crate::copystat::C::WaitsForGroups, 1);
        }
        #[cfg(feature = "diagnostics")]
        if crate::copystat::barrier_test() & 1 != 0 {
            return;
        }
        let Some(list) = host_list(this) else {
            return;
        };
        with_state(this, |_, state| state.synced());
        match wait {
            GroupsWait::Nothing => {
                NARROW_STATS[1].fetch_add(1, Relaxed);
                return;
            }
            GroupsWait::Before(sync) => {
                use windows::Win32::Graphics::Direct3D12::{D3D12_BARRIER_SYNC, D3D12_BARRIER_SYNC_ALL};
                // SAFETY: an open list.
                let scoped = crate::host::host().is_some_and(|host| unsafe {
                    crate::host::place::wait_scoped(host, &list.list, D3D12_BARRIER_SYNC(sync as i32), D3D12_BARRIER_SYNC_ALL)
                });
                if scoped {
                    NARROW_STATS[2].fetch_add(1, Relaxed);
                    return;
                }
            }
            GroupsWait::Whole => {}
        }
        NARROW_STATS[3].fetch_add(1, Relaxed);
        use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_BARRIER;
        // SAFETY: the same layout; no resource named.
        let barrier = unsafe { std::mem::transmute::<Barrier, D3D12_RESOURCE_BARRIER>(UAV_BARRIER) };
        // SAFETY: an open list.
        unsafe { list.list.barriers(&[barrier]) };
    }
    #[cfg(not(windows))]
    let _ = (this, wait);
}

/// The enhanced barriers `(group count, groups)`: buffer, texture and
/// global barriers with layouts instead of states. Every host use of a
/// title texture (clears, copies) moves its host copy to the state it needs
/// first, so only their ordering matters: one barrier on every shader
/// write (the title's buffer barriers order compute passes).
///
/// Under Wine that wait was tried lighter: none where a call names no
/// barrier after unordered access, and one for compute passes alone where
/// the groups name those alone or no draw of the list since its last full
/// wait has a shader that can store. Four calls in five were recorded so,
/// and the frame was the same in both trees (runs 53 and 55 of
/// docs/linux-wine.md, by turns in one run: 30.1 ms against 30.2, 33.5
/// against 32.5): unlike the waits around our clamps (`crate::indirect`'s
/// `narrow`), these are not what the card stands still for. Taken out again.
extern "system" fn barrier_groups(this: This, count: u32, _groups: *const u8) {
    // Narrowed (`VICTORY_NARROW_BARRIERS`): what the groups ask for, read
    // while the title's structures still stand.
    if count > 0 && crate::host::place::narrow_groups() {
        #[cfg(all(windows, feature = "diagnostics"))]
        count_groups(count, _groups);
        wait_groups(this, groups_wait(count, _groups));
        return;
    }
    // Diagnostics: counted (with what the groups ask for, where the title's
    // structures still stand: `count_groups`), and left out under
    // `VICTORY_BARRIER_TEST=groups`.
    #[cfg(all(windows, feature = "diagnostics"))]
    if count > 0 {
        count_groups(count, _groups);
        crate::copystat::add(crate::copystat::C::WaitsForGroups, 1);
        if crate::copystat::barrier_test() & 1 != 0 {
            return;
        }
    }
    #[cfg(windows)]
    if count > 0
        && let Some(list) = host_list(this)
    {
        use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_BARRIER;
        with_state(this, |_, state| state.synced());
        // SAFETY: the same layout; no resource named.
        let barrier = unsafe { std::mem::transmute::<Barrier, D3D12_RESOURCE_BARRIER>(UAV_BARRIER) };
        // SAFETY: an open list.
        unsafe { list.list.barriers(&[barrier]) };
    }
    #[cfg(not(windows))]
    let _ = (this, count);
}

/// The bottom-of-pipe value writes `(address, value, flush, flags)`, 32 and
/// 64 bits: done when the list has run, as the GPU would. Flag 1 writes the
/// GPU timestamp instead (64-bit form), flag 2 the system timestamp.
extern "system" fn write32(this: This, address: u64, value: u32, _flush: u32, _flags: u32) {
    // (As a wait for what follows: `State::synced`.)
    #[cfg(windows)]
    with_state(this, |_, state| state.synced());
    defer_write(this, address, Written::Value(u64::from(value)), 4);
    value_written(this, address, u64::from(value));
}
extern "system" fn write64(this: This, address: u64, value: u64, _flush: u32, flags: u32) {
    const GPU_TIMESTAMP: u32 = 1;
    const SYSTEM_TIMESTAMP: u32 = 2;
    let what = match flags {
        GPU_TIMESTAMP => Written::GpuTimestamp,
        SYSTEM_TIMESTAMP => Written::SystemTimestamp,
        _ => Written::Value(value),
    };
    #[cfg(windows)]
    with_state(this, |_, state| state.synced());
    defer_write(this, address, what, 8);
    if let Written::Value(value) = what {
        value_written(this, address, value);
    }
}

/// The title wrote a value at the bottom of the pipe (not a timestamp, not
/// a query result): listed (diagnostics), and with `VICTORY_CUT_WRITES=1`
/// the host list is cut right behind it, so that the value is stored when
/// the card has run the list up to there, as on the console, and not when
/// the whole list has run. Lists of other queues wait for these values
/// (the title: the compute list that builds the depth pyramid
/// waits for one, and the meshlet culling of the same frame reads that
/// pyramid). Off by default: every such write then ends a host list, and
/// each part is a submission of its own.
fn value_written(this: This, address: u64, value: u64) {
    #[cfg(windows)]
    {
        if address == 0 || this.is_null() {
            return;
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = value;
        #[cfg(feature = "diagnostics")]
        if let Some(host) = host_list(this) {
            crate::capture::op(std::ptr::from_ref(host) as usize, || {
                format!("WRITE VALUE at {address:#x} value {value:#x}")
            });
        }
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ON.get_or_init(|| std::env::var_os("VICTORY_CUT_WRITES").is_some_and(|v| v == "1"))
            || !crate::queue::cuts()
        {
            return;
        }
        // SAFETY: the title passes one of our lists; a list is recorded by
        // one thread at a time and is not submitted while it records.
        let list = unsafe { &mut *this.cast_mut().cast::<List>() };
        carried(list);
        let Some(current) = list.host.as_ref() else {
            return;
        };
        let Some(fresh) = fresh_list_of(wanted_class(current.carried())) else {
            return;
        };
        current.close();
        if let Some(done) = list.host.replace(fresh) {
            // The part so far keeps its waits; nothing stands before the
            // next one but this part itself.
            let waits = std::mem::take(&mut list.gate);
            list.earlier.push(Part { waits, host: done });
        }
        if let Some(host) = list.host.as_ref() {
            list.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replay(host);
        }
    }
    #[cfg(not(windows))]
    let _ = (this, address, value);
}

fn defer_write(this: This, address: u64, what: Written, bytes: usize) {
    if address == 0 {
        return;
    }
    #[cfg(windows)]
    if let Some(list) = host_list(this) {
        list.defer_write(address as *mut u8, what, bytes);
        return;
    }
    let _ = this;
    // Without a host GPU nothing runs later: write now.
    what.write(address as *mut u8, bytes);
}

/// The list methods by their slot in older titles' lists (the 2020-era
/// layout): IUnknown 3, object 4, device child 1, list 1, graphics list 96
/// (59 as on PC, then console ones), then versions 1-6 (6 + 1 + 1 + 11 + 3
/// + 13): 140 slots.
const METHODS: [(usize, *const ()); 52] = [
    (0, list_query as *const ()),
    (2, list_release as *const ()),
    (7, object::parent_device as *const ()),      // 0x38
    (8, list_type as *const ()),                  // 0x40
    (9, close as *const ()),                      // 0x48
    (10, reset as *const ()),                     // 0x50
    (12, state::draw as *const ()),               // 0x60 instanced
    (13, state::draw_indexed as *const ()),       // 0x68 indexed
    (14, state::dispatch as *const ()),           // 0x70
    (15, copy_buffer_region as *const ()),        // 0x78
    (16, copy_texture_region as *const ()),       // 0x80
    (17, copy_resource as *const ()),             // 0x88
    (19, resolve as *const ()),                   // 0x98
    (20, state::topology as *const ()),           // 0xa0
    (21, state::viewports as *const ()),          // 0xa8
    (22, state::scissors as *const ()),           // 0xb0
    (23, state::blend_factor as *const ()),       // 0xb8
    (24, state::stencil_ref as *const ()),        // 0xc0
    (25, set_pipeline as *const ()),              // 0xc8
    (26, barrier as *const ()),                   // 0xd0
    (32, state::heaps as *const ()),              // 0x100
    (33, ignored_state as *const ()),             // 0x108 compute root signature
    (34, ignored_state as *const ()),             // 0x110 graphics root signature
    (35, state::compute_table as *const ()),      // 0x118
    (36, state::graphics_table as *const ()),     // 0x120
    (37, state::compute_constant as *const ()),   // 0x128
    (38, state::graphics_constant as *const ()),  // 0x130
    (39, state::compute_constants as *const ()),  // 0x138
    (40, state::graphics_constants as *const ()), // 0x140
    (41, state::compute_view as *const ()),       // 0x148 CBV
    (42, state::graphics_view as *const ()),      // 0x150 CBV
    (43, state::compute_view as *const ()),       // 0x158 SRV
    (44, state::graphics_view as *const ()),      // 0x160 SRV
    (45, state::compute_view as *const ()),       // 0x168 UAV
    (46, state::graphics_view as *const ()),      // 0x170 UAV
    (47, state::index_buffer as *const ()),       // 0x178
    (48, state::vertex_buffers as *const ()),     // 0x180
    (50, state::targets as *const ()),            // 0x190
    (51, clear_dsv as *const ()),                 // 0x198
    (52, clear_rtv as *const ()),                 // 0x1a0
    (59, execute_indirect as *const ()),          // 0x1d8 indirect
    (60, copy_memory as *const ()),               // 0x1e0
    (68, state::depth_bounds as *const ()),       // 0x220 depth bounds
    (69, write32 as *const ()),                   // 0x228
    (70, write64 as *const ()),                   // 0x230
    (71, wait_value as *const ()),                // 0x238, 32 bits
    (72, wait_value64 as *const ()),              // 0x240, 64 bits
    (73, ignored_state as *const ()),             // 0x248 pixel shader depth order
    (83, copy_texture_region_x as *const ()),     // 0x298
    (84, copy_resource_x as *const ()),           // 0x2a0
    (124, ignored_state as *const ()),            // 0x3e0 shading rate
    (127, state::dispatch_mesh as *const ()),     // 0x3f8 mesh dispatch
];
/// The rest of [`METHODS`], kept apart only to stay readable.
const MORE_METHODS: [(usize, *const ()); 9] = [
    (28, query_mark as *const ()),             // 0xe0 BeginQuery
    (29, query_mark as *const ()),             // 0xe8 EndQuery
    (30, resolve_queries as *const ()),        // 0xf0
    (78, dispatch_x as *const ()),             // 0x270
    (98, state::dispatch_mesh_x as *const ()), // 0x310
    (99, driver_hint as *const ()),            // 0x318
    // Pipeline syncs at the top and bottom of the pipe, 0x408 and 0x410.
    (129, sync as *const ()),
    (130, sync as *const ()),
    (137, reset_x as *const ()), // 0x448
];

/// Newer titles' lists have two more methods in the console part of the
/// base list, after the clears (0x198/0x1a0 as before) and before
/// ExecuteIndirect, which moved from 0x1d8 to 0x1e8: every slot from 0x1d8
/// on is two later (taken here as starting exactly at 0x1d8). Inferred from
/// The title's call shapes: ExecuteIndirect 0x1e8, bottom-of-pipe
/// writes 0x238/0x240, waits 0x248/0x250, depth bounds 0x230, shading rate
/// 0x3f0/0x400, syncs 0x418/0x420, ResetX 0x458 (asserts on failure).
const fn newer_slot(slot: usize) -> usize {
    if slot >= 59 { slot + 2 } else { slot }
}

/// Methods only newer titles' lists have. 0x490: the enhanced barrier
/// `(group count, groups)`, with 16-byte groups `(type, count, barriers)`
/// and 40-byte buffer barriers (title+0x95e0 builds them). 0x470 `(u64)`,
/// called from the title's state flush with its result unused.
/// shortcut: 0x470's purpose is unknown; ignored until a title shows it
/// matters.
const NEWER_METHODS: [(usize, *const ()); 3] = [
    (142, ignored_state as *const ()),
    (146, barrier_groups as *const ()),
    (148, allocate_upload as *const ()),
];

const fn list_table(newer: bool) -> [*const (); 160] {
    let mut f = object::d3d12_object(object::missing_table::<LIST, 160>());
    let mut i = 0;
    while i < METHODS.len() + MORE_METHODS.len() {
        let (slot, method) = if i < METHODS.len() {
            METHODS[i]
        } else {
            MORE_METHODS[i - METHODS.len()]
        };
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    let mut i = 0;
    while newer && i < NEWER_METHODS.len() {
        f[NEWER_METHODS[i].0] = NEWER_METHODS[i].1;
        i += 1;
    }
    f
}

/// Every slot up to the limit exists and logs, for the methods newer
/// titles add.
static LIST_FUNCTIONS: Table<160> = Table(list_table(false));
static NEWER_LIST_FUNCTIONS: Table<160> = Table(list_table(true));
/// Of lists whose calls are written down.
#[cfg(windows)]
static THIN_FUNCTIONS: Table<160> = Table(thin::table(false));
#[cfg(windows)]
static NEWER_THIN_FUNCTIONS: Table<160> = Table(thin::table(true));

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::slot;

    /// A 2D texture's [`Shape`].
    fn flat(format: u32, side: u32, levels: u32) -> Shape {
        Shape {
            format,
            width: u64::from(side),
            height: side,
            depth_or_array: 1,
            levels,
            volume: false,
        }
    }

    /// `OMSetRenderTargets` takes at most eight targets, as D3D12 does: a
    /// count past that is not sized into a heap vector nor bound on the host
    /// list (Darner e233b4d5).
    #[cfg(windows)]
    #[test]
    fn render_target_counts_past_eight_take_the_first_eight() {
        let mut range = [0u64; 8];
        // One range: the eight views that follow the first, not nine.
        let first = 0x4000u64;
        let taken = state::target_handles(9, &first, 1, &mut range);
        let expected: Vec<u64> = (0..8).map(|i| first + 128 * i).collect();
        assert_eq!(taken, expected.as_slice());
        // Fewer than eight: as many as asked.
        assert_eq!(state::target_handles(3, &first, 1, &mut range), &expected[..3]);
        // The title's own array: the first eight handles of sixteen.
        let title: Vec<u64> = (0..16).map(|i| 0x1000 + 128 * i).collect();
        assert_eq!(state::target_handles(16, title.as_ptr(), 0, &mut range), &title[..8]);
        // A count no array could hold: eight handles are read.
        assert_eq!(state::target_handles(u32::MAX, title.as_ptr(), 0, &mut range), &title[..8]);
        // No handles at all: nothing is bound.
        assert!(state::target_handles(8, std::ptr::null(), 0, &mut range).is_empty());
        assert!(state::target_handles(8, std::ptr::null(), 1, &mut range).is_empty());
    }

    #[test]
    fn a_32_bit_wait_compares_the_value_through_its_mask() {
        let wait = |comparison, reference, mask| ValueWait { address: 0, comparison, reference, wide: false, mask };
        // Equal through the mask, not in full.
        assert!(wait(3, 0x5, 0xff).holds_for(0xab05));
        assert!(!wait(3, 0x5, u32::MAX).holds_for(0xab05));
        // Greater or equal on the masked bits only.
        assert!(!wait(7, 0x10, 0x0f).holds_for(0xff));
        // The upper half of the word read is never part of a 32-bit wait.
        assert!(wait(3, 0x1, u32::MAX).holds_for(0x7_0000_0001));
        // A 64-bit wait has no mask.
        let wide = ValueWait { address: 0, comparison: 3, reference: 0x7_0000_0001, wide: true, mask: 0xff };
        assert!(wide.holds_for(0x7_0000_0001));
    }

    #[test]
    fn a_compression_scratch_is_cut_to_the_level_it_is_copied_into() {
        const R32G32_UINT: u32 = 17;
        const R32G32B32A32_UINT: u32 = 3;
        const BC1_UNORM: u32 = 71;
        const BC7_UNORM: u32 = 98;
        // The decoration bake's 32x32 scratch copied whole into every level
        // of a 256x256 BC1 texture (9 levels: 64x64 blocks down to one).
        let bc1 = flat(BC1_UNORM, 256, 9);
        let scratch = flat(R32G32_UINT, 32, 1);
        let cut = |side: u32| Some(Some([0, 0, 0, side, side, 1]));
        let expected = [
            Some(None),
            Some(None),
            cut(16),
            cut(8),
            cut(4),
            cut(2),
            cut(1),
            cut(1),
            cut(1),
        ];
        for (level, expected) in expected.into_iter().enumerate() {
            assert_eq!(
                clip_to_destination(bc1, level as u32, [0; 3], scratch, 0, None),
                expected,
                "level {level}"
            );
        }
        // The same with a 16-byte scratch into BC7, in a second array slice.
        let bc7 = Shape {
            depth_or_array: 2,
            ..flat(BC7_UNORM, 256, 9)
        };
        let wide = flat(R32G32B32A32_UINT, 32, 1);
        assert_eq!(
            clip_to_destination(bc7, 9 + 4, [0; 3], wide, 0, None),
            cut(4)
        );
        // Levels smaller than a block take one: a 1x1 scratch fits as it is.
        let one = flat(R32G32_UINT, 1, 1);
        assert_eq!(
            clip_to_destination(bc1, 8, [0; 3], one, 0, None),
            Some(None)
        );
        // A box of its own is cut the same way; one that fits is kept.
        let given = Some([0, 0, 0, 66, 66, 1]);
        assert_eq!(
            clip_to_destination(
                flat(BC1_UNORM, 4224, 1),
                0,
                [0, 528, 0],
                flat(R32G32_UINT, 66, 1),
                0,
                given
            ),
            Some(given)
        );
        // Level 3: 32x32 texels, 8x8 blocks; from block 4 on, 4 of them.
        assert_eq!(
            clip_to_destination(bc1, 3, [16, 0, 0], scratch, 0, given),
            Some(Some([0, 0, 0, 4, 8, 1]))
        );
        // Nothing fits past the level's edge.
        assert_eq!(
            clip_to_destination(bc1, 3, [32, 0, 0], scratch, 0, None),
            None
        );
        // Block-compressed to block-compressed: the source's own edge.
        let small = flat(BC1_UNORM, 8, 2);
        assert_eq!(
            clip_to_destination(flat(BC1_UNORM, 4, 1), 0, [0; 3], small, 1, None),
            Some(None)
        );
        assert_eq!(
            clip_to_destination(flat(BC1_UNORM, 4, 1), 0, [0; 3], small, 0, None),
            Some(Some([0, 0, 0, 4, 4, 1]))
        );
        // A format without an element size passes the copy as it is.
        assert_eq!(
            clip_to_destination(flat(0, 4, 1), 0, [0; 3], scratch, 0, None),
            Some(None)
        );
    }

    /// What a call of barrier groups waits for, narrowed
    /// (`VICTORY_NARROW_BARRIERS`): from reads to reads and from no work
    /// nothing; the title's stages and compute passes where something may
    /// write; all of it where the title names stages the host does not
    /// know; every shader write where the groups cannot be read.
    #[test]
    fn narrowed_group_waits() {
        // Shader resource to copy source, and from no work: no wait.
        assert!(!group_barrier_waits(0x10, 0x80, 0x800));
        assert!(!group_barrier_waits(0, 0x8000_0000, 0x10));
        // The second half of a split barrier: its first half waited.
        assert!(!group_barrier_waits(0x8000_0000, 0x10, 0x80));
        // Unordered access, render target, copy destination, the common
        // access and no access wait.
        assert!(group_barrier_waits(0x80, 0x10, 0x200));
        assert!(group_barrier_waits(0x40, 0x8, 0x80));
        assert!(group_barrier_waits(0x200, 0x400, 0x80));
        assert!(group_barrier_waits(0x80, 0, 0x80));
        assert!(group_barrier_waits(0x80, 0x8000_0000, 0x8000_0000));
        // Video writes are not among the reads.
        assert!(group_barrier_waits(0x10_0000, 0x4_0000, 0x80));
        assert_eq!(group_sync(0x80), 0x80);
        assert_eq!(group_sync(0x40 | 0x8000_0000), 0x40 | 0x80);
        assert_eq!(group_sync(0x10_0000), 1);
        assert_eq!(group_sync(0x81), 1);
        // Groups: compute to indirect arguments, and a texture from shader
        // resource to copy source.
        let mut buffer = [0u8; 40];
        buffer[0..4].copy_from_slice(&0x80u32.to_le_bytes());
        buffer[4..8].copy_from_slice(&0x800u32.to_le_bytes());
        buffer[8..12].copy_from_slice(&0x10u32.to_le_bytes());
        buffer[12..16].copy_from_slice(&0x200u32.to_le_bytes());
        let mut texture = [0u8; 64];
        texture[0..4].copy_from_slice(&0x10u32.to_le_bytes());
        texture[4..8].copy_from_slice(&0x200u32.to_le_bytes());
        texture[8..12].copy_from_slice(&0x80u32.to_le_bytes());
        texture[12..16].copy_from_slice(&0x800u32.to_le_bytes());
        let group = |kind: u32, at: *const u8| {
            let mut g = [0u8; 16];
            g[0..4].copy_from_slice(&kind.to_le_bytes());
            g[4..8].copy_from_slice(&1u32.to_le_bytes());
            g[8..16].copy_from_slice(&(at as u64).to_le_bytes());
            g
        };
        let both = [group(2, buffer.as_ptr()), group(1, texture.as_ptr())].concat();
        assert_eq!(groups_wait(2, both.as_ptr()), GroupsWait::Before(0x80));
        assert_eq!(groups_wait(1, both[16..].as_ptr()), GroupsWait::Nothing);
        assert_eq!(groups_wait(1, std::ptr::null()), GroupsWait::Whole);
        let odd = group(7, buffer.as_ptr());
        assert_eq!(groups_wait(1, odd.as_ptr()), GroupsWait::Whole);
        for wait in [GroupsWait::Nothing, GroupsWait::Before(0x82), GroupsWait::Whole] {
            assert_eq!(GroupsWait::from_word(wait.word()), Some(wait));
        }
        assert_eq!(GroupsWait::from_word(3), None);
    }

    #[test]
    fn every_inline_command_falls_back_to_the_table() {
        let null = std::ptr::null();
        let mut allocator = null;
        assert_eq!(
            create_allocator(null, 0, &ALLOCATOR_IIDS[0], &mut allocator),
            S_OK
        );
        let mut list = null;
        let hr = create_list(null, 0, 0, allocator, null, &LIST_IIDS[1], &mut list);
        assert_eq!(hr, S_OK);
        // What the title's inline draw checks: put < draw limit.
        // SAFETY: the list is 0x560 bytes.
        let (put, draw_limit, api_limit) = unsafe {
            let at = |o: usize| list.cast::<u8>().add(o).cast::<u64>().read();
            (at(0x18), at(0x28), at(0x30))
        };
        assert!(put >= draw_limit && put >= api_limit);
        // The console's ID3D12GraphicsCommandList6, as the title asks.
        let mut same = null;
        assert_eq!(list_query(list, &LIST_IIDS[7], &mut same), S_OK);
        assert_eq!(same, list);
        assert_eq!(slot::<extern "system" fn(This) -> u32>(list, 0x10)(list), 1);
        assert_eq!(slot::<extern "system" fn(This) -> u32>(list, 0x40)(list), 0);
        assert_eq!(
            slot::<extern "system" fn(This) -> HRESULT>(list, 0x48)(list),
            S_OK
        );
        // List-owned upload memory: aligned, writable, gone at reset.
        let p = allocate_upload(list, 40, 0x100);
        assert!(!p.is_null() && (p as usize).is_multiple_of(0x100));
        // SAFETY: 40 bytes were handed out.
        unsafe { p.write_bytes(0xab, 40) };
        assert!(allocate_upload(list, 8, 0x30).is_null(), "not a power of two");
        assert_eq!(reset(list, allocator, null), S_OK);
        // SAFETY: the list is ours.
        assert!(unsafe { &(*list.cast::<List>()).uploads }.lock().unwrap().is_empty());
        let release = |o: This| slot::<extern "system" fn(This) -> u32>(o, 0x10)(o);
        assert_eq!(release(list), 0);
        assert_eq!(release(allocator), 0);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a D3D12 device"]
    fn a_completed_host_list_can_be_reused_at_replay_construction() {
        use windows::core::Interface;

        assert!(pools());
        let host = crate::host::host().expect("a D3D12 device");
        let finished = host.new_list().expect("a host list");
        let identity = Interface::as_raw(&*finished.list);
        finished.close();
        host.execute(&[&finished]);
        // SAFETY: the host device is live, and the submission has completed.
        unsafe { host.device.GetDeviceRemovedReason() }.expect("the device is healthy");
        recycle(
            vec![Detached {
                host: finished,
                _uploads: Vec::new(),
                _state: crate::draw::State::default(),
            }],
            &[0],
        );
        assert_eq!(IDLE.lock().unwrap().lists.len(), 1);
        let thin = boxed(0, std::ptr::null(), true, None);
        assert!(thin.host.is_none());
        assert_eq!(IDLE.lock().unwrap().lists.len(), 1);

        let ready = boxed(0, std::ptr::null(), false, None);
        let list = ready.host.as_ref().expect("an open host list");
        let reused = std::env::var_os("VICTORY_LIST_CREATE_POOL").is_none_or(|v| v != "0");
        assert_eq!(Interface::as_raw(&*list.list) == identity, reused);
        assert_eq!(IDLE.lock().unwrap().lists.len(), usize::from(!reused));
        list.close();
        host.execute(&[list]);
        // SAFETY: as above. The second submission uses the materialized list.
        unsafe { host.device.GetDeviceRemovedReason() }.expect("the device is healthy");
    }

    /// The host textures that aliasing and unordered access barriers name
    /// by pointer are held by the list, once each, past the title's
    /// release of their textures and until the list's reset
    /// (`VICTORY_BARRIER_KEEP`; larpcity/larp#4011). Fails with
    /// `VICTORY_BARRIER_KEEP=0`.
    #[cfg(windows)]
    #[test]
    fn the_textures_a_barrier_names_are_held_until_the_list_is_reset() {
        use std::sync::Arc;
        let Some(host) = crate::host::host() else {
            return; // no host GPU here
        };
        let list = host.new_list().expect("an open host list");
        // R8G8B8A8_UNORM with unordered access; D16_UNORM, depth and
        // unordered access (a colour twin, if twins are on).
        let colour = crate::resource::test_texture(4, 4, 28, 4);
        let depth = crate::resource::test_texture(4, 4, 55, 6);
        let copy = Arc::downgrade(&crate::resource::host_copy(colour).expect("a host copy"));
        let twin = crate::resource::twin(depth).map(|t| Arc::downgrade(&t.colour));
        let (copies, twins) = (copy.strong_count(), twin.as_ref().map(|t| t.strong_count()));

        let null = std::ptr::null();
        let uav = |first| Barrier { kind: 2, flags: 0, first, second: 0, last: 0 };
        let alias = Barrier { kind: 1, flags: 0, first: null, second: colour as u64, last: 0 };
        let mut held = Vec::new();
        for b in [uav(colour), alias, uav(depth)] {
            assert!(host_barrier(&list, &b, &mut held).is_some(), "the barrier names host textures");
        }
        list.hold_textures(held);
        // Two barriers on the colour texture: held once.
        assert_eq!(copy.strong_count(), copies + 1);
        assert_eq!(twin.as_ref().map(|t| t.strong_count()), twins.map(|n| n + 1));

        // The title lets go of both before it would submit the list.
        assert_eq!(crate::resource::test_release(colour), 0);
        assert_eq!(crate::resource::test_release(depth), 0);
        assert!(copy.upgrade().is_some(), "the list holds the released texture's host copy");
        assert!(twin.as_ref().is_none_or(|t| t.upgrade().is_some()), "and the twin");
        let (copies, twins) = (copy.strong_count(), twin.as_ref().map(|t| t.strong_count()));
        list.close();
        list.reset();
        assert_eq!(copy.strong_count(), copies - 1, "the reset lets go");
        assert_eq!(twin.as_ref().map(|t| t.strong_count()), twins.map(|n| n - 1));
    }

    /// An offset near `u64::MAX` must not overflow and write outside the
    /// query destination buffer.
    #[test]
    fn resolve_queries_rejects_overflowing_offset() {
        let null = std::ptr::null();
        let mut allocator = null;
        assert_eq!(
            create_allocator(null, 0, &ALLOCATOR_IIDS[0], &mut allocator),
            S_OK
        );
        let mut list = null;
        assert_eq!(
            create_list(null, 0, 0, allocator, null, &LIST_IIDS[1], &mut list),
            S_OK
        );
        let buffer = crate::resource::test_buffer(64);
        // Used to overflow `offset + count * 8` (panic in debug, wrap in release).
        resolve_queries(list, null, 0, 0, 2, buffer, u64::MAX - 8);
        let release = |o: This| slot::<extern "system" fn(This) -> u32>(o, 0x10)(o);
        for object in [buffer, list, allocator] {
            assert_eq!(release(object), 0);
        }
    }
}
