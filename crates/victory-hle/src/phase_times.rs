//! The title's render phases timed (`VICTORY_PHASE_TIMES=1`, off), and its
//! recording threads made to take a heavy phase first
//! (`VICTORY_PHASE_ORDER`, on; `=0` leaves the title's order; a `VICTORY_AB`
//! switch). Issue #143.
//!
//! Every render phase of a frame, serial (on the render thread) or parallel
//! (on the title's recording threads, `frame_subrender_worker_main`,
//! +0x43c4140), is called through `frame_render_phase_invoke(record)`
//! (+0x43c3890), whose record has the phase's number at +0x1c. An entry
//! hook there ([`callhook::hook_entry`]) takes the start time and sends the
//! function's return through an after stub that takes the end time; each
//! phase keeps a running average of its time (µs).
//!
//! **Times** (`VICTORY_PHASE_TIMES=1`): every 5 s a line gives, per phase
//! number and per frame, the calls, the ms recorded, the longest call, when
//! it began after the frame's first phase (62, "begin of the frame's
//! draws") and when it ended, and the share of its calls made on the
//! thread that ran phase 62 (the render thread); and the span from phase
//! 62's start to phase 64's end ("end of the frame's draws").
//!
//! **Order** (`VICTORY_PHASE_ORDER`). `frame_run_render_phases` pushes a
//! run's parallel phases on one queue, a ring of 128 job pointers at
//! +0x9c3ba30 under the lock at +0x9c3be30, in its list's order, then a
//! null job per thread; it waits for the jobs in order and sends each one's
//! list, so who records a job, and when, does not change the order of the
//! lists. A recording thread takes the queue's lock (the call at
//! +0x43c42ac), increments the last index taken (+0x9c3be4c, wrapping at
//! 128), takes that slot's job and decrements the count (+0x9c3be50). That
//! call goes through a thunk ([`callhook::redirect_call`]) whose return
//! runs [`heaviest_first`] with the lock held: of the jobs queued up to the
//! run's first null, the one whose phase records longest goes to the front
//! if it records `VICTORY_PHASE_HEAVY_US` or more (4,000 by default); the
//! others keep their order. At most `VICTORY_PHASE_MOVES` a frame (2),
//! counted from phase 62. The job's phase number is read at +8 of the job;
//! each line counts how often the phase the thread then called had that
//! number (a check of that offset).
//!
//! On this machine (runs 1465-1466, 2026-12-11) no phase reached 8 ms; the
//! scene's post effects (phase 15) record 4-6 ms and begin 4.5-4.8 ms into
//! the frame, the last parallel job to end, just before the render thread's
//! phase 64 begins: hence the lower threshold. With the order they begin
//! ~2 ms earlier at the boat save's pool and phase 64 2-3.5 ms earlier, with
//! no fps gained on the 9900X (runs 1467-1474: the frame is not held by the
//! recording there). On by default all the same, at Carlos's word: on a
//! slower processor, where the recording holds the frame, it is what
//! port-gellhorn measured (+2.6 fps on a 2016 Xeon).
//!
//! Ported from luannzin/port-gellhorn c4dd2f22 with a298260 (`GELLHORN_PHASES`
//! and `LARP_PHASE_ORDER`, in its `patches/larp-rx7600.patch` over larp's
//! `apps/larp/src/hooks.rs`), the phase call and the record's offset from
//! larp's hook table (`larp-game/src/hooks.rs`, `render_phases`). Every
//! place's bytes compared before anything is written (the queue's offsets
//! read again in our image: the worker's code at +0x43c4207..+0x43c42dc);
//! an entry hook with an after stub where larp detours the function.
//!
//! **Guards for more recording threads** (issue #149 point 2, after
//! Edynu/larp-amd-rdna e8a86d35f, 790d789bf and 03205382c). A recording
//! context gets command-buffer memory a chunk at a time
//! (`cmd_chunk_new`, +0x49b0): up to the budget its job started with, then
//! from a count of spare tokens (+0x9c3d7ec, read by that function at
//! +0x49ed), and when none is left it waits for a job to give chunks back.
//! The budget a job starts with comes from a table of five (+0x9c3d7f0) by
//! its place in the round, made for the title's five threads. With eight,
//! Edynu's form of this order (every heaviest phase first) ran the tokens
//! dry and hung four city loads of four, every recording thread waiting in
//! that function. So:
//! - the fewest spare tokens seen at a take (and, with
//!   `VICTORY_CHUNK_TIMES=1`, at every chunk got: an entry hook on
//!   `cmd_chunk_new`, timed, its waits counted) is said in the order's line;
//! - a move is left out while fewer than 16 spare tokens remain (Edynu's
//!   bound for its lighting-first move; a city frame never had fewer than
//!   20 with the title's order);
//! - a push onto the full ring of 128 jobs waits for room
//!   (`VICTORY_PHASE_QUEUE_WAIT`, on; `=0`: the title's code as it is). The
//!   title takes the ring's lock and, where the ring is full, lets it go and
//!   goes on without the entry: a job so dropped was waited for for ever by
//!   the render thread, a null one left a recording thread that never ended
//!   its turn (two city loads hung so with eight threads). Each of the three
//!   pushes' checks (`mov eax, [count]; cmp eax, 80h; jz full`, 17 bytes)
//!   becomes a call of a stub that calls [`queue_room`] with the lock: while
//!   the ring is full it lets the lock go, yields (then sleeps 1 ms at a
//!   time) and takes it again, and returns with the lock held and room; the
//!   title's code then pushes as when the ring was not full (it loads the
//!   count and the index again). The highest count seen at a push is said
//!   in the line, and at once when it reaches 96, 112 and 120.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

use victory_loader::callhook::{self, Regs};

/// `frame_render_phase_invoke(record)`; its first bytes: `mov edx,
/// [rcx+18h]; mov rax, [rcx+8]` (a third load and a jump follow).
const INVOKE: usize = 0x43c_3890;
const INVOKE_PROLOGUE: [u8; 7] = [0x8b, 0x51, 0x18, 0x48, 0x8b, 0x41, 0x08];
/// The phase's number (32 bits) in the record.
const ID_AT: usize = 0x1c;
/// In `frame_subrender_worker_main`, the call that takes the queue's lock
/// (`mov rcx, rbx` with rbx = the lock, then this call), and the function.
const TAKE_LOCK: usize = 0x43c_42ac;
const LOCK_FN: usize = 0x4e9_b640;
/// The queue: its ring of 128 job pointers, the last index taken, the
/// count queued (both 32 bits).
const RING: usize = 0x9c3_ba30;
const READ: usize = 0x9c3_be4c;
const COUNT: usize = 0x9c3_be50;
const SLOTS: usize = 128;
/// The phase's number in a job.
const JOB_ID_AT: usize = 8;
/// The function that lets the queue's lock go (`lock dec [rcx+8]; jnz
/// <wake a waiter>`), and the first bytes of both.
const UNLOCK_FN: usize = 0x4e9_b630;
const UNLOCK_BYTES: [u8; 6] = [0xf0, 0xff, 0x49, 0x08, 0x0f, 0x85];
const LOCK_BYTES: [u8; 10] = [0xb8, 0x01, 0x00, 0x00, 0x00, 0xf0, 0x0f, 0xc1, 0x41, 0x08];
/// The spare command-buffer chunk tokens (i32), and where `cmd_chunk_new`
/// reads them (`mov ecx, [rip+spare]`).
const SPARE: usize = 0x9c3_d7ec;
const SPARE_READ: usize = 0x49ed;
/// `cmd_chunk_new(context, ..)`: `push r15; push r14; push rsi`.
const CHUNK_NEW: usize = 0x49b0;
const CHUNK_NEW_PROLOGUE: [u8; 5] = [0x41, 0x57, 0x41, 0x56, 0x56];
/// A move is left out while fewer spare tokens remain.
const MOVE_SPARE: i32 = 16;
/// The pushes onto the ring after its lock is taken (the call of the lock
/// just before): the 17 bytes of `mov eax, [count]; cmp eax, 80h; jz
/// <full>`, and the bytes from the `mov rcx, rbx | rdi` that gives the lock
/// its argument to that call (the lock stays in that callee-saved register,
/// which the stub passes on).
const FULL_CHECKS: [(usize, [u8; 17], &[u8]); 3] = [
    // `frame_run_render_phases`, a barrier's nulls (one a thread).
    (
        0x43c_3b46,
        [0x8b, 0x05, 0x04, 0x83, 0x87, 0x05, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x0f, 0x84, 0xae, 0x00, 0x00, 0x00],
        &[0x48, 0x89, 0xd9],
    ),
    // `frame_run_render_phases`, a parallel phase's job.
    (
        0x43c_3c7c,
        [0x8b, 0x05, 0xce, 0x81, 0x87, 0x05, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x0f, 0x84, 0xa5, 0x03, 0x00, 0x00],
        &[0x48, 0x89, 0xd9],
    ),
    // The recording threads' shutdown, a null a thread: `mov rcx, rdi`, then
    // `shl r15, 6` and `mov byte [r15+r12+38h], 0` before the call.
    (
        0x43c_3155,
        [0x8b, 0x05, 0xf5, 0x8c, 0x87, 0x05, 0x3d, 0x80, 0x00, 0x00, 0x00, 0x0f, 0x84, 0xe3, 0x00, 0x00, 0x00],
        &[0x48, 0x89, 0xf9, 0x49, 0xc1, 0xe7, 0x06, 0x43, 0xc6, 0x44, 0x27, 0x38, 0x00],
    ),
];
/// `VICTORY_MIP_TIMES=1` (issue #148): the mip levels' routine, the one
/// caller of the pager's mip mapping (+0x28c9910, `crate::map_sources`), 8
/// direct calls of it in the image; its first bytes: `push rsi; push rdi;
/// push rbx; sub rsp, 30h`.
const MIP: usize = 0x28c_b9b0;
const MIP_PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30];
/// The phases that begin and end the frame's draws.
const FRAME_BEGINS: u32 = 62;
const FRAME_ENDS: u32 = 64;
const LINE_EVERY_NS: u64 = 5_000_000_000;

/// Our names for the numbers larp's table knows.
const NAMES: &[(u32, &str)] = &[
    (1, "lighting"),
    (2, "radar"),
    (6, "video"),
    (7, "script"),
    (9, "trees"),
    (10, "scene"),
    (11, "scene, water"),
    (15, "scene, post effects"),
    (17, "water surface"),
    (18, "reflection map"),
    (19, "indirect lighting"),
    (21, "paraboloid shadows"),
    (22, "cascade shadows"),
    (23, "cascade shadows 0"),
    (24, "cascade shadows 1"),
    (25, "cascade shadows 2"),
    (26, "cascade shadows 3"),
    (29, "phone"),
    (30, "hud"),
    (31, "front end"),
    (32, "preamble"),
    (33, "terrain virtual texture"),
    (34, "height map"),
    (35, "g-buffer"),
    (36, "sky and environment prepass"),
    (38, "ped damage"),
    (40, "rain update"),
    (41, "rain collision map"),
    (43, "mirror reflection"),
    (44, "trail map"),
    (45, "meshlet flush"),
    (46, "ray-traced local shadows"),
    (47, "ray-traced directional shadows"),
    (48, "hair cascade shadows"),
    (59, "lens distortion"),
    (62, "begin of the frame's draws"),
    (64, "end of the frame's draws"),
    (65, "g-buffer, depth prepass"),
    (66, "g-buffer, first"),
    (67, "g-buffer, opaque"),
    (69, "g-buffer, batch lod"),
    (70, "g-buffer, lod"),
    (73, "g-buffer, cutout"),
    (74, "g-buffer, decals"),
    (76, "g-buffer, trees"),
    (77, "g-buffer, grass"),
    (78, "g-buffer, ray-tracing structures"),
    (79, "g-buffer, hair"),
    (82, "g-buffer, last"),
];

fn name(id: usize) -> &'static str {
    NAMES.iter().find(|n| n.0 as usize == id).map_or("", |n| n.1)
}

static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
static AFTER: AtomicUsize = AtomicUsize::new(0);
static TAKE_AFTER: AtomicUsize = AtomicUsize::new(0);
/// The image's base, once the queue's take is hooked.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// `VICTORY_PHASE_TIMES=1`: the table in each line.
static TABLE: AtomicBool = AtomicBool::new(false);
/// Diagnostics, `VICTORY_CARD_MARKS=1`: the card's marks are told the phase
/// each thread records in for as long as it records it
/// (`victory_gpu::card_marks_phase`), and summed by it, larp's way
/// (`LARP_CARD_TIMES`, its hook `phase_invoke`).
static MARKS: AtomicBool = AtomicBool::new(false);
/// `VICTORY_PHASE_ORDER` not `0` (without `VICTORY_AB` naming it).
static ORDER_ASKED: AtomicBool = AtomicBool::new(false);
static HEAVY_US: AtomicU32 = AtomicU32::new(4000);
static MOVES: AtomicU32 = AtomicU32::new(2);

fn now_ns() -> u64 {
    START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
}

/// Per phase number, the µs a call of it records, as an average that
/// follows the last eight calls or so.
static COST: [AtomicU32; 256] = [const { AtomicU32::new(0) }; 256];
/// Per phase number since the last line: calls, ns recorded, longest ns,
/// sum of starts after the frame's first (ns), sum of ends after it, calls
/// on the render thread.
static STATS: [[AtomicU64; 6]; 256] = [const { [const { AtomicU64::new(0) }; 6] }; 256];
/// Phase 62's last start (ns), frames since the last line, the last line's
/// ns, the sum of the frames' spans (62's start to 64's end) and how many.
static FRAME: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Jobs moved since phase 62 began.
static MOVED: AtomicU32 = AtomicU32::new(0);
/// Since the last line: jobs moved, and the jobs taken whose number at +8
/// was / was not the number of the phase the thread then called.
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Since the last line: the fewest spare chunk tokens seen, the moves left
/// out for fewer than [`MOVE_SPARE`], the most entries the ring held at a
/// push or a take.
static SPARE_LEAST: AtomicI32 = AtomicI32::new(i32::MAX);
static FEW_TOKENS: AtomicU64 = AtomicU64::new(0);
static RING_MOST: AtomicI32 = AtomicI32::new(0);
/// The most entries the ring held at a push in the run (for the lines at
/// 96, 112 and 120), the pushes that found it full and the µs they waited.
static RING_PEAK: AtomicI32 = AtomicI32::new(0);
static FULL_WAITS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// `VICTORY_CHUNK_TIMES=1`, since the last line: chunks got, the ones that
/// took over 20 µs, the µs those took, the longest (µs).
static CHUNKS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static CHUNK_AFTER: AtomicUsize = AtomicUsize::new(0);
static CHUNK_TIMES: AtomicBool = AtomicBool::new(false);
/// `VICTORY_MIP_TIMES=1`, since the last line: the mip levels' routine's
/// calls and ns on the render thread from phase 64's end to phase 62's
/// start, on the render thread elsewhere, on other threads; and those
/// stretches of the render thread (how many, ns).
static MIPS: [[AtomicU64; 2]; 4] = [const { [const { AtomicU64::new(0) }; 2] }; 4];
static MIP_AFTER: AtomicUsize = AtomicUsize::new(0);
static MIP_TIMES: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The calls under way on this thread: return address, phase number,
    /// start (ns), and the card marks' phase before the call
    /// (`VICTORY_CARD_MARKS=1`, [`MARKS`]).
    static CALLS: RefCell<Vec<(u64, u32, u64, u32)>> = const { RefCell::new(Vec::new()) };
    /// The queue's lock calls under way on this thread: return address.
    static TAKES: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    /// `cmd_chunk_new` calls under way on this thread: return address, start.
    static CHUNK_CALLS: RefCell<Vec<(u64, std::time::Instant)>> = const { RefCell::new(Vec::new()) };
    /// The number at +8 of the job this thread took last, until its phase
    /// is called.
    static EXPECT: Cell<Option<u32>> = const { Cell::new(None) };
    /// Whether this thread ran phase 62 (the render thread).
    static RENDER_THREAD: Cell<bool> = const { Cell::new(false) };
    /// `VICTORY_MIP_TIMES`: the mip levels' routine's calls under way on
    /// this thread (return address, start, timeline span); on the render
    /// thread, the stretch from phase 64's end until phase 62 (its start
    /// and timeline span).
    static MIP_CALLS: RefCell<Vec<(u64, u64, victory_gpu::timeline::Span)>> = const { RefCell::new(Vec::new()) };
    static BEFORE_62: RefCell<Option<(u64, victory_gpu::timeline::Span)>> = const { RefCell::new(None) };
}

/// Whether the order is on now.
fn ordering() -> bool {
    victory_gpu::ab_pick("VICTORY_PHASE_ORDER").unwrap_or_else(|| ORDER_ASKED.load(Relaxed))
}

fn heavy_us() -> u32 {
    HEAVY_US.load(Relaxed)
}

fn moves() -> u32 {
    MOVES.load(Relaxed)
}

/// At the phase's call: its start, and its return through the after stub.
unsafe extern "C" fn phase_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved registers.
    let regs = unsafe { &mut *regs };
    let record = regs.rcx as usize;
    // SAFETY: the title's record of the phase, which the function is about
    // to read (its first instruction loads +0x18 of it).
    let id = unsafe { ((record + ID_AT) as *const u32).read_unaligned() };
    if let Some(expected) = EXPECT.with(Cell::take) {
        COUNTS[if expected == id { 1 } else { 2 }].fetch_add(1, Relaxed);
    }
    let begun = now_ns();
    if id == FRAME_BEGINS {
        if let Some((from, span)) = BEFORE_62.with(|b| b.borrow_mut().take()) {
            drop(span);
            MIPS[3][0].fetch_add(1, Relaxed);
            MIPS[3][1].fetch_add(begun.saturating_sub(from), Relaxed);
        }
        RENDER_THREAD.with(|r| r.set(true));
        MOVED.store(0, Relaxed);
        let frames = FRAME[1].fetch_add(1, Relaxed) + 1;
        let last = FRAME[2].load(Relaxed);
        if last == 0 {
            FRAME[2].store(begun, Relaxed);
            FRAME[1].store(0, Relaxed);
        } else if begun.saturating_sub(last) > LINE_EVERY_NS {
            FRAME[2].store(begun, Relaxed);
            FRAME[1].store(0, Relaxed);
            line(frames - 1);
        }
        FRAME[0].store(begun, Relaxed);
    }
    #[cfg(feature = "diagnostics")]
    let before = if MARKS.load(Relaxed) { victory_gpu::card_marks_phase(id) } else { u32::MAX };
    #[cfg(not(feature = "diagnostics"))]
    let before = u32::MAX;
    CALLS.with(|c| c.borrow_mut().push((regs.ret, id, begun, before)));
    regs.ret = AFTER.load(Relaxed) as u64;
}

/// The phase has returned: its time counted.
unsafe extern "C" fn phase_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, id, begun, before)) = CALLS.with(|c| c.borrow_mut().pop()) else {
        std::process::abort();
    };
    // SAFETY: the after stub's return-address slot.
    unsafe { *slot = ret };
    #[cfg(feature = "diagnostics")]
    if MARKS.load(Relaxed) {
        victory_gpu::card_marks_phase(before);
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = before;
    let ended = now_ns();
    let took = ended.saturating_sub(begun);
    if id == FRAME_ENDS && MIP_TIMES.load(Relaxed) && RENDER_THREAD.with(Cell::get) {
        let span = victory_gpu::timeline::span("the render thread before phase 62");
        BEFORE_62.with(|b| *b.borrow_mut() = Some((ended, span)));
    }
    if let Some(cost) = COST.get(id as usize) {
        let us = (took / 1000).min(u64::from(u32::MAX / 8)) as u32;
        let old = cost.load(Relaxed);
        cost.store(if old == 0 { us } else { (old * 7 + us) / 8 }, Relaxed);
    }
    let first = FRAME[0].load(Relaxed);
    if first == 0 || !TABLE.load(Relaxed) {
        return;
    }
    if id == FRAME_ENDS {
        FRAME[3].fetch_add(ended.saturating_sub(first), Relaxed);
        FRAME[4].fetch_add(1, Relaxed);
    }
    let Some(s) = STATS.get(id as usize) else { return };
    s[0].fetch_add(1, Relaxed);
    s[1].fetch_add(took, Relaxed);
    s[2].fetch_max(took, Relaxed);
    s[3].fetch_add(begun.saturating_sub(first), Relaxed);
    s[4].fetch_add(ended.saturating_sub(first), Relaxed);
    s[5].fetch_add(u64::from(RENDER_THREAD.with(Cell::get)), Relaxed);
}

/// At a call of the mip levels' routine: its start, and its return through
/// the after stub.
unsafe extern "C" fn mip_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved registers.
    let regs = unsafe { &mut *regs };
    let span = victory_gpu::timeline::span("the title's mip levels' routine");
    MIP_CALLS.with(|c| c.borrow_mut().push((regs.ret, now_ns(), span)));
    regs.ret = MIP_AFTER.load(Relaxed) as u64;
}

/// The mip levels' routine has returned: its time counted by where it ran.
unsafe extern "C" fn mip_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, begun, span)) = MIP_CALLS.with(|c| c.borrow_mut().pop()) else {
        std::process::abort();
    };
    // SAFETY: the after stub's return-address slot.
    unsafe { *slot = ret };
    drop(span);
    let took = now_ns().saturating_sub(begun);
    let at = if !RENDER_THREAD.with(Cell::get) {
        2
    } else if BEFORE_62.with(|b| b.borrow().is_some()) {
        0
    } else {
        1
    };
    MIPS[at][0].fetch_add(1, Relaxed);
    MIPS[at][1].fetch_add(took, Relaxed);
}

/// At the recording thread's call of the queue's lock: its return through
/// the take's after stub.
unsafe extern "C" fn take_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved registers.
    let regs = unsafe { &mut *regs };
    TAKES.with(|t| t.borrow_mut().push(regs.ret));
    regs.ret = TAKE_AFTER.load(Relaxed) as u64;
}

/// The lock is held: the heaviest queued job of the run may go first, and
/// the number of the job this thread will take is noted.
unsafe extern "C" fn take_locked(_rax: u64, slot: *mut u64) {
    let Some(ret) = TAKES.with(|t| t.borrow_mut().pop()) else {
        std::process::abort();
    };
    // SAFETY: the after stub's return-address slot.
    unsafe { *slot = ret };
    let base = BASE.load(Relaxed);
    if base == 0 {
        return;
    }
    let ring = (base + RING) as *mut usize;
    // SAFETY: the title's queue, under its lock, which this thread holds.
    let (read, count) = unsafe { (((base + READ) as *const i32).read(), ((base + COUNT) as *const i32).read()) };
    RING_MOST.fetch_max(count, Relaxed);
    let spare = spare_tokens(base);
    SPARE_LEAST.fetch_min(spare, Relaxed);
    if ordering() && MOVED.load(Relaxed) < moves() {
        // SAFETY: as above.
        match unsafe { order_step(ring, read, count, heavy_us(), &cost_of, spare) } {
            Step::Moved => {
                MOVED.fetch_add(1, Relaxed);
                COUNTS[0].fetch_add(1, Relaxed);
            }
            Step::FewTokens => {
                FEW_TOKENS.fetch_add(1, Relaxed);
            }
            Step::Kept => {}
        }
    }
    // The title takes the slot after `read` next (wrapping at 128).
    if count > 0 {
        // SAFETY: as above.
        let job = unsafe { ring.add((read as i64 + 1).rem_euclid(SLOTS as i64) as usize).read() };
        if job != 0 {
            // SAFETY: a job queued, whose phase number is at +8.
            EXPECT.with(|e| e.set(Some(unsafe { ((job + JOB_ID_AT) as *const u32).read() })));
        }
    }
}

fn cost_of(id: u32) -> u32 {
    COST.get(id as usize).map_or(0, |c| c.load(Relaxed))
}

/// The spare chunk tokens now, in the image at `base`.
fn spare_tokens(base: usize) -> i32 {
    // SAFETY: the title's count of spare tokens, an aligned i32 in its
    // `.data` that it changes with `lock cmpxchg` (bytes compared at
    // placement: `cmd_chunk_new` reads it there).
    unsafe { (*((base + SPARE) as *const AtomicI32)).load(Relaxed) }
}

/// What a take did to the order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The heaviest queued job went first.
    Moved,
    /// One would have, but fewer than [`MOVE_SPARE`] spare tokens remain.
    FewTokens,
    /// None heavy enough, or the heaviest already first.
    Kept,
}

/// [`heaviest`], moved first unless `spare` is under [`MOVE_SPARE`].
///
/// # Safety
/// As [`heaviest`].
unsafe fn order_step(ring: *mut usize, read: i32, count: i32, heavy: u32, cost: &dyn Fn(u32) -> u32, spare: i32) -> Step {
    // SAFETY: by contract.
    let Some(best) = (unsafe { heaviest(ring, read, count, heavy, cost) }) else {
        return Step::Kept;
    };
    if spare < MOVE_SPARE {
        return Step::FewTokens;
    }
    let slot = |j: usize| (read as i64 + 1 + j as i64).rem_euclid(SLOTS as i64) as usize;
    // SAFETY: by contract.
    let job = |j: usize| unsafe { ring.add(slot(j)).read() };
    let first = job(best);
    for j in (0..best).rev() {
        // SAFETY: by contract.
        unsafe { ring.add(slot(j + 1)).write(job(j)) };
    }
    // SAFETY: by contract.
    unsafe { ring.add(slot(0)).write(first) };
    Step::Moved
}

/// Of the `count` jobs queued after index `read` of the 128 at `ring`, up
/// to the first null (a run's end), the place among them of the one whose
/// phase (`cost` of its number at +8, µs) records longest, if it is `heavy`
/// or more and not first already (the others would keep their order).
///
/// # Safety
/// `ring` is the queue's ring of 128 job pointers, held under its lock; a
/// job not null has its phase number at +8.
unsafe fn heaviest(ring: *mut usize, read: i32, count: i32, heavy: u32, cost: &dyn Fn(u32) -> u32) -> Option<usize> {
    let slot = |j: usize| (read as i64 + 1 + j as i64).rem_euclid(SLOTS as i64) as usize;
    // SAFETY: by contract.
    let job = |j: usize| unsafe { ring.add(slot(j)).read() };
    let (mut best, mut most) = (0, 0);
    for j in 0..count.clamp(0, SLOTS as i32) as usize {
        let at = job(j);
        if at == 0 {
            break;
        }
        // SAFETY: by contract.
        let c = cost(unsafe { ((at + JOB_ID_AT) as *const u32).read() });
        if c > most {
            (best, most) = (j, c);
        }
    }
    (best != 0 && most >= heavy).then_some(best)
}

/// The image whose ring [`queue_room`] waits on (0: not placed).
static QUEUE_BASE: AtomicUsize = AtomicUsize::new(0);
/// The image, once its places are compared (for the spare tokens' reads).
static IMAGE: AtomicUsize = AtomicUsize::new(0);

/// Called (through the stub of [`queue_room_stub`]) where the title has
/// taken the ring's lock to push an entry and is about to check whether
/// the ring is full, with the lock's address: returns with the lock held
/// and room for the entry (see the module).
extern "system" fn queue_room(lock: usize) {
    let base = QUEUE_BASE.load(Relaxed);
    if base == 0 {
        return;
    }
    // SAFETY: the title's count of queued entries (i32), which it changes
    // under the lock this thread holds whenever it is read here.
    let queued = || unsafe { (*((base + COUNT) as *const AtomicI32)).load(Relaxed) };
    let now = queued();
    RING_MOST.fetch_max(now, Relaxed);
    let was = RING_PEAK.fetch_max(now, Relaxed);
    for mark in [96, 112, 120] {
        if was < mark && now >= mark {
            tracing::warn!(
                queued = now,
                "render phases: the title's job ring held {now} of its {SLOTS} entries at a push (a full one drops the \
                 entry; VICTORY_PHASE_QUEUE_WAIT waits for room instead)"
            );
        }
    }
    if now < SLOTS as i32 {
        return;
    }
    // SAFETY: the title's `lock(&lock)` and `unlock(&lock)`, their first
    // bytes compared at placement.
    let (lock_fn, unlock_fn) = unsafe {
        (
            std::mem::transmute::<usize, extern "system" fn(usize)>(base + LOCK_FN),
            std::mem::transmute::<usize, extern "system" fn(usize)>(base + UNLOCK_FN),
        )
    };
    let began = std::time::Instant::now();
    let mut turns = 0u32;
    while queued() >= SLOTS as i32 {
        unlock_fn(lock);
        if turns < 64 {
            std::thread::yield_now();
        } else {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        lock_fn(lock);
        turns += 1;
    }
    let us = began.elapsed().as_micros() as u64;
    let n = FULL_WAITS[0].fetch_add(1, Relaxed) + 1;
    let all = FULL_WAITS[1].fetch_add(us, Relaxed) + us;
    if n <= 4 || n.is_power_of_two() {
        tracing::warn!(
            times = n,
            waited_us = us,
            all_ms = all / 1000,
            "render phases: the title's job ring was full ({SLOTS}); the push waited for room instead of dropping the \
             entry (VICTORY_PHASE_QUEUE_WAIT)"
        );
    }
}

/// The stub a full check's site calls: [`queue_room`] with the lock (from
/// rdi or rbx) in rcx, on an aligned stack with its home space; it keeps
/// what the title's code after the site needs (it loads the count and the
/// index again, and the registers a call may change were left dead by the
/// lock's call just before).
fn queue_room_stub(lock_in_rdi: bool) -> Vec<u8> {
    let mut s = vec![0x48, 0x83, 0xec, 0x28]; // sub rsp, 28h
    s.extend(if lock_in_rdi { [0x48, 0x89, 0xf9] } else { [0x48, 0x89, 0xd9] }); // mov rcx, rdi | rbx
    s.extend([0x48, 0xb8]); // mov rax, queue_room
    s.extend((queue_room as *const () as u64).to_le_bytes());
    s.extend([0xff, 0xd0]); // call rax
    s.extend([0x48, 0x83, 0xc4, 0x28, 0xc3]); // add rsp, 28h; ret
    s
}

/// `VICTORY_CHUNK_TIMES=1`, at `cmd_chunk_new`'s entry: the spare tokens
/// noted, its return through the after stub.
unsafe extern "C" fn chunk_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved registers.
    let regs = unsafe { &mut *regs };
    let base = IMAGE.load(Relaxed);
    if base != 0 {
        SPARE_LEAST.fetch_min(spare_tokens(base), Relaxed);
    }
    CHUNK_CALLS.with(|c| c.borrow_mut().push((regs.ret, std::time::Instant::now())));
    regs.ret = CHUNK_AFTER.load(Relaxed) as u64;
}

/// `cmd_chunk_new` has returned: its time counted.
unsafe extern "C" fn chunk_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, began)) = CHUNK_CALLS.with(|c| c.borrow_mut().pop()) else {
        std::process::abort();
    };
    // SAFETY: the after stub's return-address slot.
    unsafe { *slot = ret };
    let us = began.elapsed().as_micros() as u64;
    CHUNKS[0].fetch_add(1, Relaxed);
    if us > 20 {
        CHUNKS[1].fetch_add(1, Relaxed);
        CHUNKS[2].fetch_add(us, Relaxed);
        CHUNKS[3].fetch_max(us, Relaxed);
    }
}

/// What the guards saw since the line before, for the order's line.
fn guards_text() -> String {
    let least = SPARE_LEAST.swap(i32::MAX, Relaxed);
    let few = FEW_TOKENS.swap(0, Relaxed);
    let most = RING_MOST.swap(0, Relaxed);
    let mut text = format!(
        "; spare chunk tokens at least {}, moves left out for fewer than {MOVE_SPARE}: {few}; job ring at most {most} \
         of {SLOTS}, full at a push {} times ({} ms waited in all)",
        if least == i32::MAX { "-".to_owned() } else { least.to_string() },
        FULL_WAITS[0].load(Relaxed),
        FULL_WAITS[1].load(Relaxed) / 1000
    );
    #[cfg(windows)]
    if victory_loader::recording_threads::raised() {
        let (threads, replayed) = victory_loader::recording_threads::counts();
        text += &format!("; recording threads {threads} (VICTORY_RECORDING_THREADS), setters run again {replayed} times");
    }
    if CHUNK_TIMES.load(Relaxed) {
        let [n, slow, slow_us, longest] = CHUNKS.each_ref().map(|a| a.swap(0, Relaxed));
        text += &format!(
            "; chunks (VICTORY_CHUNK_TIMES): {n} got, {slow} over 20 us ({:.1} ms in all, the longest {:.2} ms)",
            slow_us as f64 / 1000.0,
            longest as f64 / 1000.0
        );
    }
    text
}

/// The phases' times since the line before, the heaviest first.
fn line(frames: u64) {
    if frames == 0 {
        return;
    }
    let f = frames as f64;
    if MIP_TIMES.load(Relaxed) {
        let [a, b, c, d] = MIPS.each_ref().map(|m| m.each_ref().map(|x| x.swap(0, Relaxed) as f64 / f));
        tracing::info!(
            frames,
            "mip levels' routine (VICTORY_MIP_TIMES, +0x28cb9b0), per frame: on the render thread before phase 62 {:.1} \
             calls {:.3} ms, on the render thread elsewhere {:.1} calls {:.3} ms, on other threads {:.1} calls {:.3} ms; \
             the render thread from phase 64's end to phase 62's start: {:.2} stretches {:.3} ms",
            a[0],
            a[1] / 1e6,
            b[0],
            b[1] / 1e6,
            c[0],
            c[1] / 1e6,
            d[0],
            d[1] / 1e6
        );
    }
    // Without the table, the order's line one time in twelve (a minute),
    // over the frames since the last one.
    static LINES: AtomicU64 = AtomicU64::new(0);
    static ORDER_FRAMES: AtomicU64 = AtomicU64::new(0);
    let order_frames = ORDER_FRAMES.fetch_add(frames, Relaxed) + frames;
    if !TABLE.load(Relaxed) && !LINES.fetch_add(1, Relaxed).is_multiple_of(12) {
        return;
    }
    ORDER_FRAMES.store(0, Relaxed);
    let [moved, same, other] = COUNTS.each_ref().map(|a| a.swap(0, Relaxed));
    let order = format!(
        "order {} (heavy {} us, {} a frame): {:.2} jobs moved a frame; job number at +8 = the phase called {same}, \
         not {other}{}",
        if ordering() { "on" } else { "off" },
        heavy_us(),
        moves(),
        moved as f64 / order_frames as f64,
        guards_text()
    );
    if !TABLE.load(Relaxed) {
        tracing::info!(frames = order_frames, "render phases: {order}");
        return;
    }
    let mut rows: Vec<(usize, [u64; 6])> = STATS
        .iter()
        .enumerate()
        .map(|(id, s)| (id, s.each_ref().map(|a| a.swap(0, Relaxed))))
        .filter(|r| r.1[0] > 0)
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.1[1]));
    let spans = FRAME[4].swap(0, Relaxed);
    let span = FRAME[3].swap(0, Relaxed) as f64 / 1e6 / spans.max(1) as f64;
    let text: Vec<String> = rows
        .iter()
        .take(24)
        .map(|(id, [n, ns, most, at, end, render])| {
            let k = *n as f64;
            format!(
                "{id} {}: {:.2} ms ({:.1} calls, longest {:.2}, begun {:.1}, ended {:.1}, render thread {:.0}%)",
                name(*id),
                *ns as f64 / 1e6 / f,
                k / f,
                *most as f64 / 1e6,
                *at as f64 / 1e6 / k,
                *end as f64 / 1e6 / k,
                *render as f64 * 100.0 / k
            )
        })
        .collect();
    tracing::info!(
        frames,
        span_ms = format!("{span:.2}"),
        "render phases (VICTORY_PHASE_TIMES), per frame, the heaviest 24; begun/ended = ms after phase 62's \
         start, span = phase 62's start to phase 64's end: {}; {order}",
        text.join("; ")
    );
}

/// Whether `name` is set to something other than `0`.
fn set_on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v.trim() != "0")
}

/// Whether `name` is set to `0`.
fn set_off(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| v.trim() == "0")
}

/// Whether `VICTORY_AB` names the order switch.
fn order_in_ab() -> bool {
    std::env::var("VICTORY_AB").is_ok_and(|v| v.split(',').skip(1).any(|s| s.trim() == "VICTORY_PHASE_ORDER"))
}

fn number(name: &str, default: u32) -> u32 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// `mov ecx, [rip+spare]` at [`SPARE_READ`], as `cmd_chunk_new` reads the
/// spare tokens.
fn spare_read_bytes() -> Vec<u8> {
    let mut b = vec![0x8b, 0x0d];
    b.extend(((SPARE as i64 - (SPARE_READ + 6) as i64) as i32).to_le_bytes());
    b
}

/// What the parts asked for need placed.
#[derive(Debug, Clone, Copy)]
struct Parts {
    /// The phase call's entry hook (the times, the order, the lines).
    phases: bool,
    /// The recording threads' take (the order).
    order: bool,
    /// The full checks' stubs.
    queue_wait: bool,
    /// `cmd_chunk_new`'s entry hook.
    chunk_times: bool,
    /// The mip levels' routine's entry hook.
    mip_times: bool,
}

/// Every place's bytes as this build has them, else what differs.
fn differences(base: usize, size: usize, parts: Parts) -> Vec<String> {
    let mut bad = Vec::new();
    let read = |at: usize, len: usize| -> Option<&[u8]> {
        // SAFETY: inside the mapped image of `size` bytes.
        (at + len <= size).then(|| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) })
    };
    if parts.phases {
        match read(INVOKE, INVOKE_PROLOGUE.len()) {
            Some(found) if found == INVOKE_PROLOGUE => {}
            found => bad.push(format!("phase call at +{INVOKE:#x}: {found:02x?}")),
        }
    }
    // The spare tokens are read at a take and at a chunk.
    if (parts.order || parts.chunk_times) && read(SPARE_READ, 6) != Some(&spare_read_bytes()[..]) {
        bad.push(format!("the spare tokens' read at +{SPARE_READ:#x}: {:02x?}", read(SPARE_READ, 6)));
    }
    if parts.mip_times && read(MIP, MIP_PROLOGUE.len()) != Some(&MIP_PROLOGUE[..]) {
        bad.push(format!("the mip levels' routine at +{MIP:#x}: {:02x?}", read(MIP, MIP_PROLOGUE.len())));
    }
    if parts.chunk_times && read(CHUNK_NEW, 5) != Some(&CHUNK_NEW_PROLOGUE[..]) {
        bad.push(format!("cmd_chunk_new at +{CHUNK_NEW:#x}: {:02x?}", read(CHUNK_NEW, 5)));
    }
    if parts.queue_wait {
        if read(LOCK_FN, LOCK_BYTES.len()) != Some(&LOCK_BYTES[..]) {
            bad.push(format!("the queue's lock at +{LOCK_FN:#x}: {:02x?}", read(LOCK_FN, LOCK_BYTES.len())));
        }
        if read(UNLOCK_FN, UNLOCK_BYTES.len()) != Some(&UNLOCK_BYTES[..]) {
            bad.push(format!("the queue's unlock at +{UNLOCK_FN:#x}: {:02x?}", read(UNLOCK_FN, UNLOCK_BYTES.len())));
        }
        for (site, old, before) in FULL_CHECKS {
            // `mov rcx, rdi | rbx`, what lies between, and the lock's call
            // before the check.
            let from = site - 5 - before.len();
            let call = read(site - 5, 5);
            if read(site, old.len()) != Some(&old[..])
                || read(from, before.len()) != Some(before)
                || !call.is_some_and(|c| callhook::is_call_to(c, base + site - 5, base + LOCK_FN))
            {
                bad.push(format!(
                    "the ring's full check at +{site:#x}: {:02x?} {:02x?}",
                    read(from, before.len() + 5),
                    read(site, 17)
                ));
            }
        }
    }
    if parts.order {
        let found = read(TAKE_LOCK, 5);
        if !found.is_some_and(|f| callhook::is_call_to(f, base + TAKE_LOCK, base + LOCK_FN)) {
            bad.push(format!("queue's lock call at +{TAKE_LOCK:#x}: {found:02x?}"));
        }
        // `mov rcx, rbx` before it, and after it `mov eax, [rip+read]`.
        let mut after = vec![0x8b, 0x05];
        after.extend(((READ as i64 - (TAKE_LOCK + 11) as i64) as i32).to_le_bytes());
        if read(TAKE_LOCK - 3, 3) != Some(&[0x48, 0x89, 0xd9][..]) || read(TAKE_LOCK + 5, 6) != Some(&after[..]) {
            bad.push(format!(
                "around the queue's lock call: {:02x?} {:02x?}",
                read(TAKE_LOCK - 3, 3),
                read(TAKE_LOCK + 5, 6)
            ));
        }
    }
    bad
}

/// Places the hooks asked for (`VICTORY_PHASE_TIMES=1`; the order unless
/// `VICTORY_PHASE_ORDER=0`, or when `VICTORY_AB` names it; the full ring's
/// wait unless `VICTORY_PHASE_QUEUE_WAIT=0`; `VICTORY_CHUNK_TIMES=1`), on
/// the retail build only and when every place's bytes are as expected
/// (nothing is written otherwise).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn apply_asked(base: usize, size: usize, retail: bool) {
    let table = set_on("VICTORY_PHASE_TIMES");
    let order = !set_off("VICTORY_PHASE_ORDER") || order_in_ab();
    let queue_wait = !set_off("VICTORY_PHASE_QUEUE_WAIT");
    let chunk_times = set_on("VICTORY_CHUNK_TIMES");
    let mip_times = set_on("VICTORY_MIP_TIMES");
    #[cfg(feature = "diagnostics")]
    let marks = victory_gpu::card_marks_on();
    #[cfg(not(feature = "diagnostics"))]
    let marks = false;
    let parts =
        Parts { phases: table || order || chunk_times || mip_times || marks, order, queue_wait, chunk_times, mip_times };
    if !parts.phases && !queue_wait {
        tracing::info!("render phases: the title's job ring drops a push when full, as it does (VICTORY_PHASE_QUEUE_WAIT=0)");
        return;
    }
    const WITHOUT: &str = "the render phases are neither timed nor reordered, and a full job ring drops a push";
    if !retail {
        tracing::warn!("render phases: not the build these places are for; {WITHOUT}");
        return;
    }
    let bad = differences(base, size, parts);
    if !bad.is_empty() {
        tracing::warn!(differs = bad.join("; "), "render phases: not placed, the image differs; {WITHOUT}");
        return;
    }
    let _ = START.get_or_init(std::time::Instant::now);
    IMAGE.store(base, Relaxed);
    if queue_wait {
        QUEUE_BASE.store(base, Relaxed);
        let mut placed = 0;
        for (site, old, before) in FULL_CHECKS {
            let in_rdi = before[2] == 0xf9;
            // SAFETY: the caller's promise; the bytes were compared, and the
            // stub keeps what the code after them needs.
            match unsafe { callhook::call_stub(base + site, &old, &queue_room_stub(in_rdi)) } {
                Ok(()) => placed += 1,
                Err(e) => tracing::warn!(error = %e, "render phases: the job ring's full check at +{site:#x} not placed"),
            }
        }
        tracing::info!(
            placed,
            of = FULL_CHECKS.len(),
            "render phases: a push onto the title's full job ring ({SLOTS}) waits for room instead of dropping the \
             entry (VICTORY_PHASE_QUEUE_WAIT=0: as the title does)"
        );
    } else {
        tracing::info!("render phases: the title's job ring drops a push when full, as it does (VICTORY_PHASE_QUEUE_WAIT=0)");
    }
    if !parts.phases {
        return;
    }
    let stubs = callhook::after_stub(phase_returned, base + INVOKE).and_then(|a| {
        let t = if order { callhook::after_stub(take_locked, base + TAKE_LOCK)? } else { 0 };
        let c = if chunk_times { callhook::after_stub(chunk_returned, base + CHUNK_NEW)? } else { 0 };
        let m = if mip_times { callhook::after_stub(mip_returned, base + MIP)? } else { 0 };
        Ok((a, t, c, m))
    });
    let (after, take_after, chunk_after, mip_after) = match stubs {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "render phases: not placed (after stubs); the render phases are neither timed nor reordered");
            return;
        }
    };
    AFTER.store(after, Relaxed);
    TAKE_AFTER.store(take_after, Relaxed);
    CHUNK_AFTER.store(chunk_after, Relaxed);
    MIP_AFTER.store(mip_after, Relaxed);
    TABLE.store(table, Relaxed);
    ORDER_ASKED.store(!set_off("VICTORY_PHASE_ORDER"), Relaxed);
    HEAVY_US.store(number("VICTORY_PHASE_HEAVY_US", 4000), Relaxed);
    MOVES.store(number("VICTORY_PHASE_MOVES", 2), Relaxed);
    #[cfg(feature = "diagnostics")]
    if marks {
        victory_gpu::card_marks_phase_names(NAMES);
        MARKS.store(true, Relaxed);
    }
    // SAFETY: the caller's promise; `hook_entry` compares the prologue.
    if let Err(e) = unsafe { callhook::hook_entry(base + INVOKE, &INVOKE_PROLOGUE, phase_entered) } {
        MARKS.store(false, Relaxed);
        tracing::warn!(error = %e, "render phases: not placed (phase call); the render phases are neither timed nor reordered");
        return;
    }
    if order {
        BASE.store(base, Relaxed);
        // SAFETY: the caller's promise; the call's bytes were compared.
        if let Err(e) = unsafe { callhook::redirect_call(base + TAKE_LOCK, base + LOCK_FN, take_entered) } {
            BASE.store(0, Relaxed);
            tracing::warn!(error = %e, "render phases: the queue's take not hooked; phases are taken in the title's order");
        }
    }
    if mip_times {
        // SAFETY: the caller's promise; `hook_entry` compares the prologue.
        match unsafe { callhook::hook_entry(base + MIP, &MIP_PROLOGUE, mip_entered) } {
            Ok(()) => {
                MIP_TIMES.store(true, Relaxed);
                tracing::info!("render phases: the mip levels' routine (+0x28cb9b0) timed (VICTORY_MIP_TIMES)");
            }
            Err(e) => tracing::warn!(error = %e, "render phases: the mip levels' routine not hooked; VICTORY_MIP_TIMES is not followed"),
        }
    }
    if chunk_times {
        // SAFETY: the caller's promise; `hook_entry` compares the prologue.
        match unsafe { callhook::hook_entry(base + CHUNK_NEW, &CHUNK_NEW_PROLOGUE, chunk_entered) } {
            Ok(()) => CHUNK_TIMES.store(true, Relaxed),
            Err(e) => tracing::warn!(error = %e, "render phases: cmd_chunk_new not hooked; VICTORY_CHUNK_TIMES is not followed"),
        }
    }
    tracing::info!(
        table,
        order,
        card_marks = marks,
        heavy_us = heavy_us(),
        moves = moves(),
        chunk_times,
        "render phases: frame_render_phase_invoke (+0x43c3890) timed, a line every 5 s with the table, else every \
         minute{} (VICTORY_PHASE_TIMES, VICTORY_PHASE_ORDER, VICTORY_CHUNK_TIMES)",
        if order {
            "; the recording threads' take (+0x43c42ac) may move the heaviest queued phase first, not while fewer \
             than 16 spare chunk tokens remain"
        } else {
            ""
        }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_phases_have_names() {
        assert_eq!(name(FRAME_BEGINS as usize), "begin of the frame's draws");
        assert_eq!(name(FRAME_ENDS as usize), "end of the frame's draws");
        assert_eq!(name(200), "");
    }

    #[test]
    fn the_heavy_job_of_the_run_goes_first_across_the_wrap() {
        // Jobs whose phase number at +8 is 200 to 204.
        let made: Vec<[u32; 4]> = (200..205).map(|id| [0, 0, id, 0]).collect();
        let at = |i: usize| made[i].as_ptr() as usize;
        let mut ring = [0usize; SLOTS];
        // The last taken is 125: the run sits in 126, 127, 0, 1, a null in
        // 2, then 204 (the next run) in 3.
        for (slot, i) in [(126, 0), (127, 1), (0, 2), (1, 3), (3, 4)] {
            ring[slot] = at(i);
        }
        let cost = |id: u32| match id {
            202 => 9000,
            204 => 50_000,
            _ => 100,
        };
        // Too few spare tokens: left as it is.
        // SAFETY: our ring and jobs.
        let step = unsafe { order_step(ring.as_mut_ptr(), 125, 6, 4000, &cost, MOVE_SPARE - 1) };
        assert_eq!(step, Step::FewTokens);
        assert_eq!([126, 127, 0, 1].map(|s| ring[s]), [at(0), at(1), at(2), at(3)]);
        // SAFETY: as above.
        let step = unsafe { order_step(ring.as_mut_ptr(), 125, 6, 4000, &cost, MOVE_SPARE) };
        assert_eq!(step, Step::Moved);
        let order: Vec<usize> = [126, 127, 0, 1].iter().map(|&s| ring[s]).collect();
        assert_eq!(order, vec![at(2), at(0), at(1), at(3)]);
        assert_eq!(ring[2], 0);
        // The heavy one already first, or none heavy enough: no change,
        // whatever the tokens.
        for spare in [0, MOVE_SPARE, i32::MAX] {
            // SAFETY: as above.
            assert_eq!(unsafe { order_step(ring.as_mut_ptr(), 125, 6, 4000, &cost, spare) }, Step::Kept);
            // SAFETY: as above.
            assert_eq!(unsafe { order_step(ring.as_mut_ptr(), 126, 5, 4000, &cost, spare) }, Step::Kept);
        }
    }

    #[test]
    fn the_full_checks_read_the_rings_count() {
        for (site, old, before) in FULL_CHECKS {
            // `mov rcx, rbx | rdi` first.
            assert!(before[..3] == [0x48, 0x89, 0xd9] || before[..3] == [0x48, 0x89, 0xf9]);
            assert_eq!(old[..2], [0x8b, 0x05]);
            let rel = i32::from_le_bytes([old[2], old[3], old[4], old[5]]) as i64;
            assert_eq!(site as i64 + 6 + rel, COUNT as i64, "at +{site:#x}");
            // cmp eax, 80h; jz rel32.
            assert_eq!(old[6..13], [0x3d, 0x80, 0, 0, 0, 0x0f, 0x84]);
        }
    }

    #[test]
    fn the_spare_tokens_are_read_as_the_title_reads_them() {
        // `mov ecx, [rip+0x9c38df9]` at +0x49ed in the retail build.
        assert_eq!(spare_read_bytes(), [0x8b, 0x0d, 0xf9, 0x8d, 0xc3, 0x09]);
    }

    #[test]
    fn the_queue_stub_calls_with_the_lock_on_an_aligned_stack() {
        for (in_rdi, mov) in [(true, [0x48, 0x89, 0xf9]), (false, [0x48, 0x89, 0xd9])] {
            let s = queue_room_stub(in_rdi);
            assert_eq!(s[..4], [0x48, 0x83, 0xec, 0x28]);
            assert_eq!(s[4..7], mov);
            assert_eq!(s[7..9], [0x48, 0xb8]);
            assert_eq!(u64::from_le_bytes(s[9..17].try_into().unwrap()), queue_room as *const () as u64);
            assert_eq!(s[17..], [0xff, 0xd0, 0x48, 0x83, 0xc4, 0x28, 0xc3]);
        }
    }
}
