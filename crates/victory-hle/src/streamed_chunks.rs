//! The title's streamed chunks told to the layer's counts
//! (`VICTORY_STREAMED_COUNT=1`, diagnostics builds; off by default: the
//! title's code is left as it is). Issue #138, step 2.
//!
//! Three functions of the title say when a streamed resource's chunks are
//! final and when they stop being so (gamingwithhomie/larp, the detours of
//! `apps/larp/src/hooks.rs` and the table of `crates/larp-game/src/hooks.rs`,
//! for this same executable):
//!
//! - every streamed resource's place function ends with a call of
//!   `fn(map)` at +0x50f75c0 (on a console it writes the chunks' cache lines
//!   back when the pager's two windows are one; with two windows it returns
//!   at once): the map's physical chunks are placed;
//! - `fn(address, size, is_physical)` at +0x4f8eb60 gives one chunk back;
//! - `fn(manager, map)` at +0x4f8ea40 releases a map, some of whose chunks
//!   go back without the function above.
//!
//! Each gets an entry hook (`victory_loader::callhook`) that tells
//! `victory_gpu::streamed` and lets the title's function run as it is: the
//! title sees the same registers, flags and stack. The place function's
//! first instruction reads the window's base relative to itself, so its
//! thunk runs the same read by the global's address instead. The retail
//! build only, and nothing is written unless the three entries' bytes are
//! as expected.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use victory_gpu::streamed::{self, Windows};
use victory_loader::callhook::{self, Regs};

/// Where a placed resource's map is named: `mov rax, [rip+0x4d264f9]`, the
/// base of the pager's window A.
const PLACED: usize = 0x50f_75c0;
const PLACED_ENTRY: [u8; 7] = [0x48, 0x8B, 0x05, 0xF9, 0x64, 0xD2, 0x04];
/// The release of one chunk: `sub rsp, 0x98`.
const RELEASE: usize = 0x4f8_eb60;
const RELEASE_ENTRY: [u8; 7] = [0x48, 0x81, 0xEC, 0x98, 0, 0, 0];
/// The release of a map: `push r15; push r14; push rsi; push rdi; push rbx`.
const RELEASE_MAP: usize = 0x4f8_ea40;
const RELEASE_MAP_ENTRY: [u8; 7] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53];
/// The title's globals: window A's base, the windows' size, window B's base.
const WINDOW_GLOBALS: [usize; 3] = [0x9e1_dac0, 0x9e1_dac8, 0x9e1_dad0];

const PLACES: [(&str, usize, &[u8]); 3] = [
    ("the place functions' end", PLACED, &PLACED_ENTRY),
    ("the release of one chunk", RELEASE, &RELEASE_ENTRY),
    ("the release of a map", RELEASE_MAP, &RELEASE_MAP_ENTRY),
];

/// The image's base once the hooks are placed.
static BASE: AtomicUsize = AtomicUsize::new(0);

/// The pager's windows as the title's globals hold them now.
fn windows() -> Windows {
    let base = BASE.load(Relaxed);
    // SAFETY: the title's globals, eight bytes each, in its mapped image
    // (the base is stored before any hook can run).
    let [cpu, size, gpu] = WINDOW_GLOBALS.map(|rva| unsafe { ((base + rva) as *const usize).read_volatile() });
    Windows { cpu, size, gpu }
}

/// `mov rax, [at]` that runs anywhere, in the place of the read relative to
/// itself the place functions' end begins with.
fn absolute_load(at: usize) -> [u8; 10] {
    let mut code = [0x48, 0xA1, 0, 0, 0, 0, 0, 0, 0, 0];
    code[2..].copy_from_slice(&(at as u64).to_le_bytes());
    code
}

/// At the entry of `fn(map)`.
unsafe extern "C" fn placed(regs: *mut Regs) {
    // SAFETY: the thunk's saved registers.
    let map = unsafe { (*regs).rcx } as usize;
    streamed::placed(windows(), map);
}

/// At the entry of `fn(address, size, is_physical)`, the third a byte.
unsafe extern "C" fn releasing(regs: *mut Regs) {
    // SAFETY: the thunk's saved registers.
    let r = unsafe { &*regs };
    if r.r8 & 0xff != 0 {
        streamed::released(windows(), r.rcx as usize, r.rdx as usize);
    }
}

/// At the entry of `fn(manager, map)`.
unsafe extern "C" fn map_releasing(regs: *mut Regs) {
    // SAFETY: the thunk's saved registers.
    let map = unsafe { (*regs).rdx } as usize;
    streamed::map_released(windows(), map);
}

/// Hooks the three functions if `VICTORY_STREAMED_COUNT=1`, on the retail
/// build only and when every entry's bytes are as expected (nothing is
/// written otherwise).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn install_asked(base: usize, size: usize, retail: bool) {
    if !streamed::on() {
        return;
    }
    if !retail {
        tracing::warn!("streamed chunks: not the build these places are for; nothing is counted");
        return;
    }
    let mut bad = Vec::new();
    for (what, rva, want) in PLACES {
        if rva + want.len() > size {
            bad.push(format!("{what} at +{rva:#x}: past the image"));
            continue;
        }
        // SAFETY: inside the caller's mapped image.
        let got = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, want.len()) };
        if got != want {
            bad.push(format!("{what} at +{rva:#x}: {got:02x?}"));
        }
    }
    if !bad.is_empty() || WINDOW_GLOBALS[2] + 8 > size {
        tracing::warn!(differs = bad.join("; "), "streamed chunks: no hook placed, the image differs; nothing is counted");
        return;
    }
    BASE.store(base, Relaxed);
    let load = absolute_load(base + WINDOW_GLOBALS[0]);
    // SAFETY: the caller's promise; each entry is whole instructions that no
    // jump lands inside, the two releases' position independent, the place
    // functions' end's read given by its address.
    let hooked = unsafe {
        callhook::hook_entry_as(base + PLACED, &PLACED_ENTRY, &load, placed)
            .and_then(|()| callhook::hook_entry(base + RELEASE, &RELEASE_ENTRY, releasing))
            .and_then(|()| callhook::hook_entry(base + RELEASE_MAP, &RELEASE_MAP_ENTRY, map_releasing))
    };
    if let Err(e) = hooked {
        tracing::warn!(error = %e, "streamed chunks: a hook was not placed; the counts of this run are not to be read");
        return;
    }
    tracing::info!(
        "streamed chunks: counted (VICTORY_STREAMED_COUNT=1; nothing changes in what is copied): hooks at the place \
         functions' end +{PLACED:#x}, the release of one chunk +{RELEASE:#x} and the release of a map +{RELEASE_MAP:#x}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_place_functions_end_reads_window_a_s_base() {
        // `mov rax, [rip+disp32]`: the address after the instruction plus
        // its displacement.
        let disp = i32::from_le_bytes(PLACED_ENTRY[3..].try_into().unwrap());
        assert_eq!(PLACED_ENTRY[..3], [0x48, 0x8B, 0x05]);
        assert_eq!(PLACED + PLACED_ENTRY.len() + disp as usize, WINDOW_GLOBALS[0]);
    }

    #[test]
    fn the_read_in_its_place_names_the_global_by_its_address() {
        let code = absolute_load(0x1_49e1_dac0);
        assert_eq!(code, [0x48, 0xA1, 0xc0, 0xda, 0xe1, 0x49, 0x01, 0, 0, 0]);
    }
}
