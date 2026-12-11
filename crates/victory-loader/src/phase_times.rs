//! The title's render phases timed (`VICTORY_PHASE_TIMES=1`, off by
//! default): a diagnostic (issue #143). Nothing of the title changes but its
//! call of a phase going through a thunk of ours.
//!
//! Every render phase of a frame, serial (on the render thread) or parallel
//! (on the title's recording threads, `frame_subrender_worker_main`), is
//! called through `frame_render_phase_invoke(record)` (+0x43c3890), whose
//! record has the phase's number at +0x1c. An entry hook there
//! ([`crate::callhook::hook_entry`]) takes the start time and sends the
//! function's return through an after stub that takes the end time. Every
//! 5 s a line gives, per phase number and per frame: the calls, the ms
//! recorded, the longest call, when it began after the frame's first phase
//! (62, "begin of the frame's draws") and when it ended, and the share of
//! its calls made on the thread that ran phase 62 (the render thread); and
//! the span from phase 62's start to phase 64's end ("end of the frame's
//! draws", where the render thread waits for the recorded lists and sends
//! them).
//!
//! What it showed (issue #143, runs 1465-1475): no phase of 8 ms on the
//! 9900X; the scene's post effects (15, 4-6 ms) are the last parallel job
//! to end, begun 4.5 ms into the frame. Moving that job to the front of the
//! recording threads' queue (port-gellhorn's order, kept aside as
//! `~/Games/victory-logs/patches/i143-phase-order.patch`) started it ~2 ms
//! earlier and phase 64 2-3.5 ms earlier at the boat save's pool, with no
//! fps gained there or anywhere: the frame is not held by the recording.
//!
//! Ported from luannzin/port-gellhorn c4dd2f22 (`GELLHORN_PHASES`, in its
//! `patches/larp-rx7600.patch` over larp's `apps/larp/src/hooks.rs`), the
//! place and the record's offset from larp's hook table
//! (`larp-game/src/hooks.rs`, `render_phases`). Same place, its bytes
//! compared before anything is written; an entry hook with an after stub
//! where larp detours the function.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use crate::callhook::{self, Regs};

/// `frame_render_phase_invoke(record)`; its first bytes: `mov edx,
/// [rcx+18h]; mov rax, [rcx+8]` (a third load and a jump follow).
const INVOKE: usize = 0x43c_3890;
const INVOKE_PROLOGUE: [u8; 7] = [0x8b, 0x51, 0x18, 0x48, 0x8b, 0x41, 0x08];
/// The phase's number (32 bits) in the record.
const ID_AT: usize = 0x1c;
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

fn now_ns() -> u64 {
    START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
}

/// Per phase number since the last line: calls, ns recorded, longest ns,
/// sum of starts after the frame's first (ns), sum of ends after it, calls
/// on the render thread.
static STATS: [[AtomicU64; 6]; 256] = [const { [const { AtomicU64::new(0) }; 6] }; 256];
/// Phase 62's last start (ns), frames since the last line, the last line's
/// ns, the sum of the frames' spans (62's start to 64's end) and how many.
static FRAME: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

thread_local! {
    /// The calls under way on this thread: return address, phase number,
    /// start (ns).
    static CALLS: RefCell<Vec<(u64, u32, u64)>> = const { RefCell::new(Vec::new()) };
    /// Whether this thread ran phase 62 (the render thread).
    static RENDER_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// At the phase's call: its start, and its return through the after stub.
unsafe extern "C" fn phase_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved registers.
    let regs = unsafe { &mut *regs };
    let record = regs.rcx as usize;
    // SAFETY: the title's record of the phase, which the function is about
    // to read (its first instruction loads +0x18 of it).
    let id = unsafe { ((record + ID_AT) as *const u32).read_unaligned() };
    let begun = now_ns();
    if id == FRAME_BEGINS {
        RENDER_THREAD.with(|r| r.set(true));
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
    let first = FRAME[0].load(Relaxed);
    if first == 0 {
        return;
    }
    if id == FRAME_ENDS {
        FRAME[3].fetch_add(ended.saturating_sub(first), Relaxed);
        FRAME[4].fetch_add(1, Relaxed);
    }
    let Some(s) = STATS.get(id as usize) else { return };
    let took = ended.saturating_sub(begun);
    s[0].fetch_add(1, Relaxed);
    s[1].fetch_add(took, Relaxed);
    s[2].fetch_max(took, Relaxed);
    s[3].fetch_add(begun.saturating_sub(first), Relaxed);
    s[4].fetch_add(ended.saturating_sub(first), Relaxed);
    s[5].fetch_add(u64::from(RENDER_THREAD.with(Cell::get)), Relaxed);
}

/// The phases' times since the line before, the heaviest first.
fn line(frames: u64) {
    if frames == 0 {
        return;
    }
    let f = frames as f64;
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
         start, span = phase 62's start to phase 64's end: {}",
        text.join("; ")
    );
}

/// Places the hook if `VICTORY_PHASE_TIMES=1`, on the retail build only and
/// when the function's first bytes are as expected (nothing is written
/// otherwise).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn apply_asked(base: usize, size: usize, retail: bool) {
    if std::env::var("VICTORY_PHASE_TIMES").map_or(true, |v| v.trim() != "1") {
        return;
    }
    const WITHOUT: &str = "the render phases are not timed";
    if !retail {
        tracing::warn!("render phase times: not the build this place is for; {WITHOUT}");
        return;
    }
    if INVOKE + INVOKE_PROLOGUE.len() > size {
        tracing::warn!("render phase times: the image is too small; {WITHOUT}");
        return;
    }
    let stub = match callhook::after_stub(phase_returned, base + INVOKE) {
        Ok(stub) => stub,
        Err(e) => {
            tracing::warn!(error = %e, "render phase times: not placed (after stub); {WITHOUT}");
            return;
        }
    };
    AFTER.store(stub, Relaxed);
    let _ = START.get_or_init(std::time::Instant::now);
    // SAFETY: the caller's promise; `hook_entry` compares the prologue.
    match unsafe { callhook::hook_entry(base + INVOKE, &INVOKE_PROLOGUE, phase_entered) } {
        Ok(()) => tracing::info!(
            "render phase times: frame_render_phase_invoke (+0x43c3890) timed, a line every 5 s \
             (VICTORY_PHASE_TIMES=1)"
        ),
        Err(e) => tracing::warn!(error = %e, "render phase times: not placed; {WITHOUT}"),
    }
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
}
