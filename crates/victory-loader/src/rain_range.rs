//! The rain collision volume's height range, taken with the view it belongs
//! to (`VICTORY_RAIN_RANGE`, on by default as at the source; `=0` leaves the
//! title's code as it is; `=watch` only counts, see below). Issue #134 point
//! 3: in a drive in rain through town (run1300-i134-town-drive, 2026-12-09)
//! not one of the build's 19,085 reads came after the phase's range had
//! moved on; kept on for the places and moments not driven (fast climbs,
//! flight, rain starting), as it costs nothing.
//!
//! In rain the title draws a top-down depth map of the scene around the
//! camera (the rain collision phase), and `pass_weathering_heightmap_build`
//! turns it into the map of world heights that the ground fog and the
//! weathering read: height = top + depth * (bottom - top). The phase's
//! update, in the game tick, writes the view and the top and bottom
//! together. At the update/render sync the phase's prepare
//! (`pass_rain_collision_render_prepare_q`, +0x200e050) copies the view for
//! the depth draws, but not the top and bottom: the build reads those from
//! the phase when the render thread records it, and by then the next
//! frame's tick may have written the next frame's. A frame's depth is then
//! read with the next frame's range and every height of the map is wrong
//! for that frame: the ground fog jumps for a frame whenever the range
//! changes.
//!
//! So the pair is copied right after the prepare (an entry hook whose
//! return goes through an after stub, `crate::callhook`), and the build's
//! two calls of the phase's getter (+0x359defd, +0x359df10, each followed
//! by one load at +0xf50 or +0xf54 of what it returns) give an address
//! whose +0xf50 is the copy (`crate::callhook::call_returning`: the getter
//! is `mov rax, [rip+x]; ret`, so only `rax` changes).
//!
//! The count line ("rain height range", at the first read, then at most
//! every 30 s; the build runs only in rain: none in a dry run): the build's
//! reads, and those at which the phase's own range was not the copy, i.e.
//! at which the title as it is would have read the next frame's range.
//! `VICTORY_RAIN_RANGE=watch` counts the same with the title's code left to
//! read the phase (the two calls only pass through a thunk of ours): the
//! "before" figure.
//!
//! Ported from tyr0nsur/Darner 39f14dad (`DARNER_RAIN_RANGE`, its
//! `apps/darner/src/rain_range.rs`), itself from CNF-Larp / larp
//! (larpcity), `larp-hle/src/rainrange.rs`. Same places and offsets, every
//! place's bytes compared before anything is written; the getter replaced
//! by a stub that touches `rax` only, where Darner calls a Rust function.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

use crate::callhook::{self, Regs};

/// `pass_rain_collision_render_prepare_q(phase) -> byte`; its first bytes:
/// push rsi; push rdi; sub rsp, 38h.
const PREPARE: usize = 0x200_e050;
const PREPARE_PROLOGUE: [u8; 6] = [0x56, 0x57, 0x48, 0x83, 0xec, 0x38];
/// The two `call pass_rain_collision_phase_get` of
/// `pass_weathering_heightmap_build`, and the getter.
const READS: [usize; 2] = [0x359_defd, 0x359_df10];
const GETTER: usize = 0x11a_9430;
/// In the phase object: the top, then the bottom (two floats).
const RANGE_AT: usize = 0xf50;

/// The top and the bottom as the phase had them at its last prepare (the
/// floats' bits), laid out as the phase has them.
static RANGE: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
/// The phase object, from its prepare (for the count).
static PHASE: AtomicUsize = AtomicUsize::new(0);
static AFTER: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The prepares under way on this thread: return address and phase.
    static PREPARES: RefCell<Vec<(u64, usize)>> = const { RefCell::new(Vec::new()) };
}

/// At the prepare's entry: its return goes through the after stub.
unsafe extern "C" fn prepare_entered(regs: *mut Regs) {
    // SAFETY: `callhook`'s saved registers.
    let regs = unsafe { &mut *regs };
    PREPARES.with(|p| p.borrow_mut().push((regs.ret, regs.rcx as usize)));
    regs.ret = AFTER.load(Relaxed) as u64;
}

/// The prepare has copied its view for the draws: the range that goes with
/// that view is copied too.
unsafe extern "C" fn prepare_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, phase)) = PREPARES.with(|p| p.borrow_mut().pop()) else {
        std::process::abort();
    };
    // SAFETY: the after stub's return-address slot.
    unsafe { *slot = ret };
    if phase == 0 {
        return;
    }
    // SAFETY: two floats of the phase object, whose prepare just ran.
    let pair = unsafe { ((phase + RANGE_AT) as *const [u32; 2]).read_unaligned() };
    RANGE[0].store(pair[0], Relaxed);
    RANGE[1].store(pair[1], Relaxed);
    PHASE.store(phase, Relaxed);
}

/// The build's reads, and those at which the phase's own range was not the
/// copy's, since the last line.
static READ: AtomicU64 = AtomicU64::new(0);
static MOVED: AtomicU64 = AtomicU64::new(0);
static LAST_LINE: AtomicU64 = AtomicU64::new(0);

/// At each of the build's two calls of the getter: counted.
unsafe extern "C" fn read_counted(_regs: *mut Regs) {
    READ.fetch_add(1, Relaxed);
    let phase = PHASE.load(Relaxed);
    if phase != 0 {
        // SAFETY: two floats of the phase object, which lives as long as the
        // title's render phases; the tick may be writing them, either value
        // is a range it had.
        let live = unsafe { ((phase + RANGE_AT) as *const [u32; 2]).read_volatile() };
        let copy = [RANGE[0].load(Relaxed), RANGE[1].load(Relaxed)];
        MOVED.fetch_add(u64::from(live != copy), Relaxed);
    }
    let now = START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1;
    // A line at the first read (the build runs only in rain), then at most
    // every 30 s.
    let last = LAST_LINE.load(Relaxed);
    if (last == 0 || now >= last + 30_000) && LAST_LINE.compare_exchange(last, now, Relaxed, Relaxed).is_ok() {
        let reads = READ.swap(0, Relaxed);
        let moved = MOVED.swap(0, Relaxed);
        tracing::info!(
            reads,
            moved,
            mode = MODE.load(Relaxed),
            "rain height range since the last line: reads by the height map's build, and how many came after \
             the phase's own range had moved on from the one its view was prepared with (VICTORY_RAIN_RANGE; \
             mode 1: the build reads the copy, 2: watch only, the title reads the phase)"
        );
    }
}

static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
/// 1: on, 2: watch.
static MODE: AtomicU32 = AtomicU32::new(0);

/// `VICTORY_RAIN_RANGE`: 0 off, 1 on (default), `watch` counts only.
fn mode() -> u32 {
    match std::env::var("VICTORY_RAIN_RANGE").map(|v| v.trim().to_ascii_lowercase()) {
        Ok(v) if v == "0" => 0,
        Ok(v) if v == "watch" => 2,
        _ => 1,
    }
}

/// Every place's bytes as this build has them, else what differs.
fn differences(base: usize, size: usize) -> Vec<String> {
    let mut bad = Vec::new();
    let read = |at: usize, len: usize| -> Option<&[u8]> {
        // SAFETY: inside the mapped image of `size` bytes.
        (at + len <= size).then(|| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) })
    };
    match read(PREPARE, PREPARE_PROLOGUE.len()) {
        Some(found) if found == PREPARE_PROLOGUE => {}
        found => bad.push(format!("prepare at +{PREPARE:#x}: {found:02x?}")),
    }
    for site in READS {
        let found = read(site, 5);
        if !found.is_some_and(|f| callhook::is_call_to(f, base + site, base + GETTER)) {
            bad.push(format!("height map build's call at +{site:#x}: {found:02x?}"));
        }
    }
    bad
}

/// Places the hook and the two call changes unless `VICTORY_RAIN_RANGE=0`,
/// on the retail build only and when every place's bytes are as expected
/// (nothing is written otherwise).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn apply_asked(base: usize, size: usize, retail: bool) {
    const WITHOUT: &str = "the height map's build reads the range as the tick leaves it";
    let mode = mode();
    if mode == 0 {
        tracing::info!("rain height range: left as the title has it (VICTORY_RAIN_RANGE=0)");
        return;
    }
    if !retail {
        tracing::warn!("rain height range: not the build these places are for; {WITHOUT}");
        return;
    }
    let bad = differences(base, size);
    if !bad.is_empty() {
        tracing::warn!(differs = bad.join("; "), "rain height range: not placed, the image differs; {WITHOUT}");
        return;
    }
    let stub = match callhook::after_stub(prepare_returned, base + PREPARE) {
        Ok(stub) => stub,
        Err(e) => {
            tracing::warn!(error = %e, "rain height range: not placed (after stub); {WITHOUT}");
            return;
        }
    };
    AFTER.store(stub, Relaxed);
    MODE.store(mode, Relaxed);
    // The prepare first: alone it only copies the range. Then the two calls;
    // the first changed and the second refused would read two ranges: both
    // were compared above, so a refusal there ends the run.
    // SAFETY: the caller's promise; `hook_entry` compares the prologue again.
    if let Err(e) = unsafe { callhook::hook_entry(base + PREPARE, &PREPARE_PROLOGUE, prepare_entered) } {
        tracing::warn!(error = %e, "rain height range: not placed (prepare); {WITHOUT}");
        return;
    }
    let copy = (RANGE.as_ptr() as usize).wrapping_sub(RANGE_AT) as u64;
    for (i, site) in READS.into_iter().enumerate() {
        // SAFETY: the caller's promise; the call's bytes were compared.
        let done = unsafe {
            if mode == 1 {
                callhook::call_returning(base + site, base + GETTER, copy, Some(read_counted))
            } else {
                callhook::redirect_call(base + site, base + GETTER, read_counted)
            }
        };
        if let Err(e) = done {
            if i == 0 {
                tracing::warn!(error = %e, "rain height range: not placed (build's calls); {WITHOUT}");
                return;
            }
            panic!("rain height range: the build's second call at +{site:#x} not changed after the first: {e}");
        }
    }
    tracing::info!(
        mode = if mode == 1 { "on" } else { "watch" },
        "rain height range: the prepare (+0x200e050) copies the phase's range (+0xf50) with its view; the height \
         map build's calls (+0x359defd, +0x359df10) {} (VICTORY_RAIN_RANGE)",
        if mode == 1 { "read the copy" } else { "are counted only" }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_copy_is_where_the_build_loads_from() {
        let base = (RANGE.as_ptr() as usize).wrapping_sub(RANGE_AT);
        assert_eq!(base.wrapping_add(RANGE_AT), RANGE.as_ptr() as usize);
        assert_eq!(base.wrapping_add(RANGE_AT + 4), RANGE[1].as_ptr() as usize);
    }

    #[test]
    fn the_places_do_not_overlap() {
        let mut places = vec![(PREPARE, PREPARE_PROLOGUE.len())];
        places.extend(READS.map(|r| (r, 5)));
        for (i, &(a, la)) in places.iter().enumerate() {
            for &(b, lb) in &places[i + 1..] {
                assert!(a + la <= b || b + lb <= a, "{a:#x} and {b:#x}");
            }
        }
    }
}
