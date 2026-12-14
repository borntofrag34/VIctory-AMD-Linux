//! The title's asynchronous compute, turned off by its own switch: by
//! default since 2026-12-14 (issue #148); `VICTORY_TITLE_ASYNC_COMPUTE=1`
//! leaves the title's own, on.
//!
//! At +0x19f4f78 the title stores 1 in the byte its renderer reads to put
//! lighting and other compute work on a second queue, which waits for
//! fences the drawing queue signals. Storing 0 there instead, that work is
//! recorded in the drawing queue's own lists, in order. Another build of
//! this code turns it off for a reason of its own (larp,
//! `larp-game/src/subrender.rs`, `async_compute`: its added recording
//! threads have no second context); here it was first an experiment, to
//! see what the two queues cost on one host queue (issue #111: slower at
//! the car park, ray tracing off). With ray tracing on, at the boat save by
//! turns, three rounds: the pool 35.9 -> 37.8 fps, the café 61.0 -> 62.0,
//! the interview 85.9 -> 88.1 (its p90 low 70.1 -> 65.4); off by default
//! at Carlos's word.

use crate::resolution::Site;

/// `mov byte [g_rdev_async_compute_enabled_q], 1`.
const STORE: Site = Site {
    at: 0x19f_4f78,
    what: "async compute's switch",
    bytes: &[0xc6, 0x05, 0xda, 0xe9, 0xf4, 0x08, 0x01],
};
const STORE_OFF: [u8; 7] = [0xc6, 0x05, 0xda, 0xe9, 0xf4, 0x08, 0x00];

/// Whether the title's switch is to be turned off: unless
/// `VICTORY_TITLE_ASYNC_COMPUTE=1`.
pub fn asked() -> bool {
    off_for(std::env::var_os("VICTORY_TITLE_ASYNC_COMPUTE").as_deref())
}

/// Off unless the switch's value is `1`.
fn off_for(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_none_or(|v| v != "1")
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
            tracing::info!(site = %site, "the title's asynchronous compute is off (VICTORY_TITLE_ASYNC_COMPUTE=1: the title's own, on)");
        }
        Patched::Differs => {
            tracing::warn!(site = %site, "the title's asynchronous compute left on: unexpected bytes (another build?)");
        }
        Patched::Failed(why) => {
            tracing::warn!(site = %site, why, "the title's asynchronous compute left on");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_compute_is_off_unless_the_switch_says_1() {
        assert!(off_for(None));
        assert!(off_for(Some("0".as_ref())));
        assert!(off_for(Some("".as_ref())));
        assert!(!off_for(Some("1".as_ref())));
    }
}
