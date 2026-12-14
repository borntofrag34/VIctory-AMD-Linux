//! The streaming pager's two windows made one (`VICTORY_PAGER_ONE_WINDOW=1`,
//! off by default), the first step of the pager's port from
//! gamingwithhomie/larp; issue #138.
//!
//! **It does not work as it stands: the title ends 1.5 s in** (its own
//! breakpoint at title+0x23d8f03, an archive's object not made). With the
//! title's own allocator kept, one window is not enough for it: an
//! archive's 592-byte header read to 0x581760900 (where its small
//! allocations' page lies in every run) is written over by a 49,520-byte
//! read the title placed at 0x581760000 (at 0x581820000 without the
//! switch), and the header read back has no `RPF9`; seen with the
//! request trace (`VICTORY_DSTORAGE_TRACE=2`) and probes at the archive's
//! construction (title+0xfc2540, +0x1fb2600). Each part left out alone
//! (the two places below, the copies' pages left as they are, every
//! window B mapping dropped, the streamed chunks' hooks) the title ends
//! the same. Which path of the allocator hands the page out twice was not
//! traced: larp replaces the allocator whole (`pager_alloc_map`,
//! `pager_free_map`, `pager_span_encode`, `readback_dest` beside
//! `pager_init`), and that is the next step.
//!
//! The title's pager hands streamed resources address ranges in two windows
//! of 24 GiB, A for the CPU and B for the GPU, and maps its pool's physical
//! pages under them: window A with `XMemMapPhysicalPagesScatter` when it
//! flushes its map operations (title+0xf2c470, at each submission), window
//! B with the page-mapping copies of its copy queue (`victory_gpu`'s queue,
//! `CopyPageMappingsBatchX`), right after. A page of a resource the GPU
//! reads is so mapped twice, and here each mapping takes views down and
//! puts views up under the process's one address-space lock: at the pool of
//! the boat save 114 pages a frame, 1.8 ms a frame for window A and 3.5 for
//! window B, on the thread that submits (one run, `VICTORY_DSTORAGE_LOG`).
//!
//! larp publishes one arena as both windows (`apps/larp/src/hooks.rs`
//! `pager_init`, `crates/larp-gpu/src/pager.rs`), so that every address the
//! title moves from one window to the other is the arena address itself.
//! Here that part alone: the title's pager stays, with its pool, its pool
//! view and its copy queue, and window B's base is made window A's in the
//! pager's init, once both are set and before anything reads them: at its
//! call of title+0x555b0f0 (+0x1e6c1e9), the first call after the init's
//! two ways of setting them meet. A call site and not the instruction
//! where they meet, as the hook's thunk keeps the stack aligned for a
//! function's entry only (a first try hooked +0x1e6c1e2, inside the
//! function, and the routine faulted on a misaligned stack). The title's
//! window B stays reserved and unused, as larp leaves it. Then:
//!
//! - a page the pager maps into both windows (its map operation 0) is
//!   mapped by the scatter call, and the page-mapping copy that follows
//!   finds it shown already: `crate::modules::xmem` leaves a page that shows
//!   what it is asked to show (and an unmap where nothing is shown) as it
//!   is ([`joined`]);
//! - a page mapped into one window only (the CPU's side of a resource, or a
//!   level only the GPU reads) is shown at its one address, which nothing
//!   else maps: the pager hands each offset to one owner, and frees with
//!   the operation that matches how it mapped (bits 62 and 63 of the page's
//!   frame, read at title+0x4f8ef60 and +0x4f8ef40);
//! - the two places of the title that ask whether the windows are one keep
//!   their two-window way: the readback's destination (title+0x979b38, its
//!   `je` made two `nop`: a texture is copied out whenever the title wants a
//!   copy, larp's replacement drops the same test) and the end of the place
//!   functions (title+0x50f75ce, the same: no write-back of the placed
//!   chunks' cache lines).
//!
//! What it gives up: on a console a mapping in window B is applied by the
//! GPU in order with the work sent before it; here the scatter call changes
//! the one window at once. The page-mapping copies still wait for the
//! landing of work sent ahead that writes the pages, and count a remap
//! under such writes (`victory_gpu::host`; none at the pool).
//!
//! The retail build only, and nothing is written unless all three places
//! hold the bytes expected.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use victory_loader::callhook::{self, Regs};
use victory_loader::frame_rate::Patched;
use victory_loader::resolution::{self, Site};

/// The title's globals: window A's base and window B's.
const WINDOW_A: usize = 0x9e1_dac0;
const WINDOW_B: usize = 0x9e1_dad0;

/// In the pager's init, once both windows are set by either of its ways
/// (its own reservations, or the windows the boot reserved) and before
/// they are read: its `call` of title+0x555b0f0 (with the window's pages,
/// `rcx`), the first after the two ways meet.
const JOINED: usize = 0x1e6_c1e9;
const JOINED_TARGET: usize = 0x555_b0f0;

/// The readback's destination: `cmp rcx, rax` (window A, window B) and
/// `je` past the question whether the texture is to be copied out.
const READBACK: Site = Site {
    at: 0x97_9b35,
    what: "the readback's destination: copied out unless the windows are one",
    bytes: &[0x48, 0x39, 0xC1, 0x74, 0x12],
};
const READBACK_CODE: [u8; 5] = [0x48, 0x39, 0xC1, 0x90, 0x90];

/// The end of the place functions: `cmp rax, [window B]`, `je` to the
/// cache-line write-back, `ret`.
const PLACED_END: Site = Site {
    at: 0x50f_75c7,
    what: "the place functions' end: returns unless the windows are one",
    bytes: &[0x48, 0x3B, 0x05, 0x02, 0x65, 0xD2, 0x04, 0x74, 0x01, 0xC3],
};
const PLACED_END_CODE: [u8; 9] = [0x48, 0x3B, 0x05, 0x02, 0x65, 0xD2, 0x04, 0x90, 0x90];

/// The image's base once the places are written.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// Whether window B was made window A.
static JOINED_DONE: AtomicBool = AtomicBool::new(false);

/// `VICTORY_PAGER_ONE_WINDOW=1`.
fn asked() -> bool {
    std::env::var("VICTORY_PAGER_ONE_WINDOW").is_ok_and(|v| v.trim() == "1")
}

/// Whether the pager's windows are one: a mapping asked for at an address
/// that already shows it is left as it is.
pub(crate) fn joined() -> bool {
    JOINED_DONE.load(Relaxed)
}

/// In the pager's init, before its windows are read (the call's thunk:
/// every volatile register kept, the stack aligned).
unsafe extern "C" fn joining(_: *mut Regs) {
    let base = BASE.load(Relaxed);
    let (a, b) = ((base + WINDOW_A) as *mut usize, (base + WINDOW_B) as *mut usize);
    // SAFETY: the title's globals, eight bytes each, in its mapped image;
    // only the init's thread uses them yet.
    let (window_a, window_b) = unsafe { (a.read_volatile(), b.read_volatile()) };
    if window_a == 0 || window_a == window_b {
        return;
    }
    // SAFETY: as above.
    unsafe { b.write_volatile(window_a) };
    JOINED_DONE.store(true, Relaxed);
    tracing::info!(
        "the pager's windows made one (VICTORY_PAGER_ONE_WINDOW=1): window B is window A at {window_a:#x}; the title's \
         window B at {window_b:#x} stays reserved and unused"
    );
}

/// Makes the pager's two windows one if `VICTORY_PAGER_ONE_WINDOW=1`, on the
/// retail build only and when all three places hold the bytes expected
/// (nothing is written otherwise).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn install_asked(base: usize, size: usize, retail: bool) {
    if !asked() {
        return;
    }
    const WITHOUT: &str = "the pager's two windows stay apart, as without VICTORY_PAGER_ONE_WINDOW";
    if !retail {
        tracing::warn!("pager's windows: not the build these places are for; {WITHOUT}");
        return;
    }
    let joined_there = JOINED + 5 <= size && {
        // SAFETY: the caller's mapped image; the read is inside it (above).
        let found = unsafe { std::slice::from_raw_parts((base + JOINED) as *const u8, 5) };
        callhook::is_call_to(found, base + JOINED, base + JOINED_TARGET)
    };
    // SAFETY: as above.
    let (readback, placed) = unsafe { (resolution::matches(base, size, &READBACK), resolution::matches(base, size, &PLACED_END)) };
    if !joined_there || readback != Patched::Done || placed != Patched::Done || WINDOW_B + 8 > size {
        tracing::warn!(
            init = joined_there,
            readback = ?readback,
            placed = ?placed,
            "pager's windows: the image differs, nothing written; {WITHOUT}"
        );
        return;
    }
    BASE.store(base, Relaxed);
    // The two places first: with two windows they do what the title does
    // (the windows differ), so a hook that fails after them leaves the
    // title as it was.
    // SAFETY: the caller's promise; the bytes were compared above.
    let written = unsafe {
        [
            resolution::write(base, size, &READBACK, &READBACK_CODE),
            resolution::write(base, size, &PLACED_END, &PLACED_END_CODE),
        ]
    };
    if let Some(failed) = written.iter().find(|w| **w != Patched::Done) {
        tracing::warn!(?failed, "pager's windows: a place was not written; {WITHOUT}");
        return;
    }
    // SAFETY: the caller's promise; the call's bytes were compared above.
    if let Err(e) = unsafe { callhook::redirect_call(base + JOINED, base + JOINED_TARGET, joining) } {
        tracing::warn!(error = %e, "pager's windows: the init's hook was not placed; {WITHOUT}");
        return;
    }
    tracing::info!(
        "pager's windows: window B will be window A (VICTORY_PAGER_ONE_WINDOW=1; hook at a call in the pager's init +{JOINED:#x}, the \
         readback's destination +{:#x} and the place functions' end +{:#x} kept on their two-window way)",
        READBACK.at,
        PLACED_END.at
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_place_functions_end_compares_window_b() {
        // `cmp rax, [rip+disp32]`: the address after the instruction plus
        // its displacement.
        let disp = i32::from_le_bytes(PLACED_END.bytes[3..7].try_into().unwrap());
        assert_eq!(PLACED_END.at + 7 + disp as usize, WINDOW_B);
    }

    #[test]
    fn the_init_s_call_is_the_one_hooked() {
        // `call rel32` at +0x1e6c1e9 as the image holds it: e8 02 ef 6e 03.
        let rel = i32::from_le_bytes([0x02, 0xEF, 0x6E, 0x03]);
        assert_eq!((JOINED as i64 + 5 + i64::from(rel)) as usize, JOINED_TARGET);
        let base = 0x1_4000_0000;
        assert!(callhook::is_call_to(&[0xE8, 0x02, 0xEF, 0x6E, 0x03], base + JOINED, base + JOINED_TARGET));
    }

    #[test]
    fn each_place_keeps_its_compare_and_drops_its_jump() {
        for (site, code) in [(&READBACK, &READBACK_CODE[..]), (&PLACED_END, &PLACED_END_CODE[..])] {
            let jump = code.len() - 2;
            assert_eq!(code[..jump], site.bytes[..jump]);
            assert_eq!(site.bytes[jump], 0x74, "{}", site.what);
            assert_eq!(code[jump..], [0x90, 0x90]);
        }
    }
}
