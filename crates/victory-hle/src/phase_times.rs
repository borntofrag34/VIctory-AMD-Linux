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

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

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
    (69, "g-buffer, batch lod"),
    (70, "g-buffer, lod"),
    (73, "g-buffer, cutout"),
    (74, "g-buffer, decals"),
    (76, "g-buffer, trees"),
    (77, "g-buffer, grass"),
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

thread_local! {
    /// The calls under way on this thread: return address, phase number,
    /// start (ns).
    static CALLS: RefCell<Vec<(u64, u32, u64)>> = const { RefCell::new(Vec::new()) };
    /// The queue's lock calls under way on this thread: return address.
    static TAKES: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    /// The number at +8 of the job this thread took last, until its phase
    /// is called.
    static EXPECT: Cell<Option<u32>> = const { Cell::new(None) };
    /// Whether this thread ran phase 62 (the render thread).
    static RENDER_THREAD: Cell<bool> = const { Cell::new(false) };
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
    CALLS.with(|c| c.borrow_mut().push((regs.ret, id, begun)));
    regs.ret = AFTER.load(Relaxed) as u64;
}

/// The phase has returned: its time counted.
unsafe extern "C" fn phase_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, id, begun)) = CALLS.with(|c| c.borrow_mut().pop()) else {
        std::process::abort();
    };
    // SAFETY: the after stub's return-address slot.
    unsafe { *slot = ret };
    let ended = now_ns();
    let took = ended.saturating_sub(begun);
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
    if ordering()
        && MOVED.load(Relaxed) < moves()
        // SAFETY: as above.
        && unsafe { heaviest_first(ring, read, count, heavy_us(), &cost_of) }
    {
        MOVED.fetch_add(1, Relaxed);
        COUNTS[0].fetch_add(1, Relaxed);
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

/// Of the `count` jobs queued after index `read` of the 128 at `ring`, up
/// to the first null (a run's end), the one whose phase (`cost` of its
/// number at +8, µs) records longest goes first, if it is `heavy` or more;
/// the others keep their order. Whether one moved.
///
/// # Safety
/// `ring` is the queue's ring of 128 job pointers, held under its lock; a
/// job not null has its phase number at +8.
unsafe fn heaviest_first(ring: *mut usize, read: i32, count: i32, heavy: u32, cost: &dyn Fn(u32) -> u32) -> bool {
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
    if best == 0 || most < heavy {
        return false;
    }
    let first = job(best);
    for j in (0..best).rev() {
        // SAFETY: by contract.
        unsafe { ring.add(slot(j + 1)).write(job(j)) };
    }
    // SAFETY: by contract.
    unsafe { ring.add(slot(0)).write(first) };
    true
}

/// The phases' times since the line before, the heaviest first.
fn line(frames: u64) {
    if frames == 0 {
        return;
    }
    let f = frames as f64;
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
         not {other}",
        if ordering() { "on" } else { "off" },
        heavy_us(),
        moves(),
        moved as f64 / order_frames as f64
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

/// Every place's bytes as this build has them, else what differs.
fn differences(base: usize, size: usize, order: bool) -> Vec<String> {
    let mut bad = Vec::new();
    let read = |at: usize, len: usize| -> Option<&[u8]> {
        // SAFETY: inside the mapped image of `size` bytes.
        (at + len <= size).then(|| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) })
    };
    match read(INVOKE, INVOKE_PROLOGUE.len()) {
        Some(found) if found == INVOKE_PROLOGUE => {}
        found => bad.push(format!("phase call at +{INVOKE:#x}: {found:02x?}")),
    }
    if order {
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
/// `VICTORY_PHASE_ORDER=0`, or when `VICTORY_AB` names it), on the retail
/// build only and
/// when every place's bytes are as expected (nothing is written otherwise).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn apply_asked(base: usize, size: usize, retail: bool) {
    let table = set_on("VICTORY_PHASE_TIMES");
    let order = !set_off("VICTORY_PHASE_ORDER") || order_in_ab();
    if !table && !order {
        return;
    }
    const WITHOUT: &str = "the render phases are neither timed nor reordered";
    if !retail {
        tracing::warn!("render phases: not the build these places are for; {WITHOUT}");
        return;
    }
    let bad = differences(base, size, order);
    if !bad.is_empty() {
        tracing::warn!(differs = bad.join("; "), "render phases: not placed, the image differs; {WITHOUT}");
        return;
    }
    let stubs = callhook::after_stub(phase_returned, base + INVOKE).and_then(|a| {
        let t = if order { callhook::after_stub(take_locked, base + TAKE_LOCK)? } else { 0 };
        Ok((a, t))
    });
    let (after, take_after) = match stubs {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "render phases: not placed (after stubs); {WITHOUT}");
            return;
        }
    };
    AFTER.store(after, Relaxed);
    TAKE_AFTER.store(take_after, Relaxed);
    TABLE.store(table, Relaxed);
    ORDER_ASKED.store(!set_off("VICTORY_PHASE_ORDER"), Relaxed);
    HEAVY_US.store(number("VICTORY_PHASE_HEAVY_US", 4000), Relaxed);
    MOVES.store(number("VICTORY_PHASE_MOVES", 2), Relaxed);
    let _ = START.get_or_init(std::time::Instant::now);
    // SAFETY: the caller's promise; `hook_entry` compares the prologue.
    if let Err(e) = unsafe { callhook::hook_entry(base + INVOKE, &INVOKE_PROLOGUE, phase_entered) } {
        tracing::warn!(error = %e, "render phases: not placed (phase call); {WITHOUT}");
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
    tracing::info!(
        table,
        order,
        heavy_us = heavy_us(),
        moves = moves(),
        "render phases: frame_render_phase_invoke (+0x43c3890) timed, a line every 5 s with the table, else every \
         minute{} (VICTORY_PHASE_TIMES, VICTORY_PHASE_ORDER)",
        if order { "; the recording threads' take (+0x43c42ac) may move the heaviest queued phase first" } else { "" }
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
        // SAFETY: our ring and jobs.
        assert!(unsafe { heaviest_first(ring.as_mut_ptr(), 125, 6, 4000, &cost) });
        let order: Vec<usize> = [126, 127, 0, 1].iter().map(|&s| ring[s]).collect();
        assert_eq!(order, vec![at(2), at(0), at(1), at(3)]);
        assert_eq!(ring[2], 0);
        // The heavy one already first, or none heavy enough: no change.
        // SAFETY: as above.
        assert!(!unsafe { heaviest_first(ring.as_mut_ptr(), 125, 6, 4000, &cost) });
        // SAFETY: as above.
        assert!(!unsafe { heaviest_first(ring.as_mut_ptr(), 126, 5, 4000, &cost) });
    }
}
