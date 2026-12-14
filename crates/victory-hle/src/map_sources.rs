//! Who asks the streaming pager for its page mappings
//! (`VICTORY_MAP_SOURCES=1`, diagnostics builds, off): the six calls of the
//! pager's map-operation emitter (title+0xf7c20, `fn(cmds, op, address,
//! size)`) each get a hook that counts the operations and the 64 KiB pages
//! they name, by call site and by operation (0 both windows, 1 window A, 2
//! window B, 3 unmap both, 4 unmap A, 5 unmap B), and a thread logs the
//! totals every two seconds. Issue #138: which of the title's paths the
//! pager's mapping cost comes from, before larp's allocator (which serves
//! the resource maps) is ported in its place.
//!
//! The retail build only, and nothing is written unless each site is that
//! call.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use victory_loader::callhook::{self, Regs};

/// The emitter.
const EMIT: usize = 0xf_7c20;

/// Its callers: the call's place and what the caller is.
const SITES: [(usize, &str); 6] = [
    (0x14_c7bb, "the resource maps' hand-out (+0x14c640)"),
    (0x28c_993b, "the mip levels' mapping (+0x28c9910, from +0x28cb9b0)"),
    (0x4f8_ede6, "the resource maps' release (+0x4f8ed40), first"),
    (0x4f8_ef15, "the resource maps' release, second"),
    (0x4f8_f00d, "the resource maps' release, third"),
    (0x523_8579, "the small pages' hand-out (near +0x5238500)"),
];

/// Per site and operation: calls, then pages.
static COUNTS: [[[AtomicU64; 2]; 8]; 6] =
    [const { [const { [const { AtomicU64::new(0) }; 2] }; 8] }; 6];

fn asked() -> bool {
    std::env::var("VICTORY_MAP_SOURCES").is_ok_and(|v| v.trim() == "1")
}

unsafe extern "C" fn counted<const K: usize>(regs: *mut Regs) {
    // SAFETY: the thunk's saved registers: `edx` the operation, `r9` the
    // size in bytes.
    let (op, size) = unsafe { ((*regs).rdx as u32 as usize, (*regs).r9) };
    let c = &COUNTS[K][op.min(7)];
    c[0].fetch_add(1, Relaxed);
    c[1].fetch_add(size.div_ceil(64 << 10), Relaxed);
}

const ROUTINES: [callhook::Before; 6] =
    [counted::<0>, counted::<1>, counted::<2>, counted::<3>, counted::<4>, counted::<5>];

fn line() -> String {
    let mut parts = Vec::new();
    for (k, (site, what)) in SITES.iter().enumerate() {
        let ops: Vec<String> = (0..8)
            .filter_map(|op| {
                let calls = COUNTS[k][op][0].load(Relaxed);
                (calls > 0).then(|| format!("op{op} {calls} calls {} pages", COUNTS[k][op][1].load(Relaxed)))
            })
            .collect();
        if !ops.is_empty() {
            parts.push(format!("+{site:#x} {what}: {}", ops.join(", ")));
        }
    }
    parts.join(" | ")
}

/// Counts the six call sites of the map-operation emitter if
/// `VICTORY_MAP_SOURCES=1`, on the retail build only and when each site is
/// that call (nothing is written otherwise).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn install_asked(base: usize, size: usize, retail: bool) {
    if !asked() {
        return;
    }
    if !retail {
        tracing::warn!("map sources: not the build these places are for; nothing counted");
        return;
    }
    for (k, (site, _)) in SITES.iter().enumerate() {
        let there = site + 5 <= size && {
            // SAFETY: inside the caller's mapped image.
            let found = unsafe { std::slice::from_raw_parts((base + site) as *const u8, 5) };
            callhook::is_call_to(found, base + site, base + EMIT)
        };
        if !there {
            tracing::warn!(site = format_args!("+{site:#x}"), "map sources: not the emitter's call; nothing counted");
            return;
        }
        let _ = k;
    }
    for (k, (site, _)) in SITES.iter().enumerate() {
        // SAFETY: the caller's promise; each site's call was compared above.
        if let Err(e) = unsafe { callhook::redirect_call(base + site, base + EMIT, ROUTINES[k]) } {
            tracing::warn!(error = %e, site = format_args!("+{site:#x}"), "map sources: a hook was not placed");
        }
    }
    let _ = std::thread::Builder::new().name("map sources".into()).spawn(|| {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            tracing::info!("map sources (since the start, VICTORY_MAP_SOURCES=1): {}", line());
        }
    });
    tracing::info!("map sources: the pager's six calls of its map-operation emitter (+{EMIT:#x}) are counted");
}
