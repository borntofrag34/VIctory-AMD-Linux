//! The title's asynchronous compute, turned off by its own switch
//! (`VICTORY_TITLE_ASYNC_COMPUTE=0`; the title's own, on, otherwise).
//!
//! At +0x19f4f78 the title stores 1 in the byte its renderer reads to put
//! lighting and other compute work on a second queue, which waits for
//! fences the drawing queue signals. Storing 0 there instead, that work is
//! recorded in the drawing queue's own lists, in order. Another build of
//! this code turns it off for a reason of its own (larp,
//! `larp-game/src/subrender.rs`, `async_compute`: its added recording
//! threads have no second context); here it is an experiment, to see what
//! the two queues cost on one host queue (issue #111).

use crate::resolution::Site;

/// `mov byte [g_rdev_async_compute_enabled_q], 1`.
const STORE: Site = Site {
    at: 0x19f_4f78,
    what: "async compute's switch",
    bytes: &[0xc6, 0x05, 0xda, 0xe9, 0xf4, 0x08, 0x01],
};
const STORE_OFF: [u8; 7] = [0xc6, 0x05, 0xda, 0xe9, 0xf4, 0x08, 0x00];

/// Whether the title's switch is to be turned off.
pub fn asked() -> bool {
    std::env::var_os("VICTORY_TITLE_ASYNC_COMPUTE").is_some_and(|v| v == "0")
}

/// Turns the switch off if asked, with a line that says what was done.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) {
    use crate::frame_rate::Patched;

    if !asked() {
        return;
    }
    if crate::recording_threads::raised() {
        tracing::info!("the title's asynchronous compute is off already (VICTORY_RECORDING_THREADS)");
        return;
    }
    // SAFETY: caller's promise.
    let done = unsafe { crate::resolution::write(base, size, &STORE, &STORE_OFF) };
    let site = format!("{:#x}", STORE.at);
    match done {
        Patched::Done => {
            tracing::info!(site = %site, "the title's asynchronous compute is off (VICTORY_TITLE_ASYNC_COMPUTE=0)");
        }
        Patched::Differs => {
            tracing::warn!(site = %site, "the title's asynchronous compute left on: unexpected bytes (another build?)");
        }
        Patched::Failed(why) => {
            tracing::warn!(site = %site, why, "the title's asynchronous compute left on");
        }
    }
}
