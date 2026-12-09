//! Waits for the card that end: [`wait_card`] in place of
//! `WaitForSingleObject(event, INFINITE)` where a thread waits for work it
//! sent to the card.
//!
//! A device removal already wakes those waits (the fence reads
//! `u64::MAX`), and the run then ends with the reason. A card that stops
//! without a reset does not: the wait never ends, and the title's
//! watchdog, quietened by our heartbeat sites, never ends the run either.
//! So the wait wakes once a second, asks the device whether it was
//! removed, and after `VICTORY_CARD_WAIT_LIMIT` seconds (60 by default;
//! `=0`: no limit, as before) ends the run with what it waited for.
//! After ReTerryDavis/ReVIctory PR #306 (from larp #3372).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};

/// How long a wait goes before the device is asked again.
const TICK: Duration = Duration::from_secs(1);

/// The limit in whole ticks (`None`: none), read once.
fn limit() -> Option<u32> {
    static LIMIT: OnceLock<Option<u32>> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        let seconds = match std::env::var("VICTORY_CARD_WAIT_LIMIT") {
            Ok(v) => match v.trim().parse::<u32>() {
                Ok(s) => s,
                Err(_) => {
                    tracing::warn!(value = v, "VICTORY_CARD_WAIT_LIMIT expects seconds: 60 is used");
                    60
                }
            },
            Err(_) => 60,
        };
        tracing::info!(
            seconds,
            "card waits: the device is asked every second, and a wait ends the run after this many seconds \
             (VICTORY_CARD_WAIT_LIMIT, 0 = no limit)"
        );
        (seconds > 0).then_some(seconds)
    })
}

/// Why a wait ended without its event.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// The device was removed, with its reason.
    Removed(String),
    /// The limit passed, in ticks.
    TooLong(u32),
    /// The wait itself failed, with its return.
    Failed(u32),
}

/// Waits for `event`, `tick` at a time, asking `removed` after each tick;
/// gives up after `limit` ticks.
pub(crate) fn wait_event(
    event: HANDLE,
    tick: Duration,
    limit: Option<u32>,
    removed: impl Fn() -> Option<String>,
) -> Result<u32, Ended> {
    let ms = tick.as_millis().clamp(1, u128::from(INFINITE - 1)) as u32;
    let mut ticks = 0u32;
    loop {
        // SAFETY: an event handle of the caller's.
        let r = unsafe { WaitForSingleObject(event, ms) };
        if r == WAIT_OBJECT_0 {
            return Ok(ticks);
        }
        if r != WAIT_TIMEOUT {
            return Err(Ended::Failed(r.0));
        }
        ticks += 1;
        if let Some(reason) = removed() {
            return Err(Ended::Removed(reason));
        }
        if limit.is_some_and(|l| ticks >= l) {
            return Err(Ended::TooLong(ticks));
        }
    }
}

/// The longest wait so far, in ticks: said when it passes a new mark, so a
/// run shows how near a legitimate wait comes to the limit.
static LONGEST: AtomicU64 = AtomicU64::new(0);

/// Waits for `event`, set by a fence the card reaches once it has run what
/// was sent; ends the run (`super::fail`) if the device is removed meanwhile
/// or the card has not got there after the limit.
pub(crate) fn wait_card(event: HANDLE) {
    let removed = || {
        let host = super::HOST.get()?.as_ref()?;
        // SAFETY: a plain query on our device.
        unsafe { host.device.GetDeviceRemovedReason() }.err().map(|e| e.to_string())
    };
    match wait_event(event, TICK, limit(), removed) {
        Ok(0) => {}
        Ok(ticks) => {
            if u64::from(ticks) > LONGEST.fetch_max(u64::from(ticks), Ordering::Relaxed) {
                tracing::warn!(
                    seconds = ticks,
                    "card waits: a wait for the card lasted this many seconds (the longest so far)"
                );
            }
        }
        Err(Ended::Removed(reason)) => {
            super::fail(format_args!("the card was removed while a thread waited for it ({reason})"))
        }
        Err(Ended::TooLong(ticks)) => super::fail(format_args!(
            "the card did not reach what a thread waited for in {ticks} s: a hang without a reset \
             (VICTORY_CARD_WAIT_LIMIT sets the limit, 0 = none)"
        )),
        Err(Ended::Failed(r)) => super::fail(format_args!("waiting for the card failed ({r:#x})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::System::Threading::CreateEventW;

    /// A fence nothing ever signals: the wait ends at the limit, and says so.
    #[test]
    fn a_fence_never_reached_ends_at_the_limit() {
        let Some(host) = super::super::host() else {
            return;
        };
        // SAFETY: objects of our own.
        unsafe {
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let event = CreateEventW(None, false, false, None).unwrap();
            fence.SetEventOnCompletion(1, event).unwrap();
            let started = std::time::Instant::now();
            let ended = wait_event(event, Duration::from_millis(20), Some(5), || None);
            assert_eq!(ended, Err(Ended::TooLong(5)));
            assert!(started.elapsed() < Duration::from_secs(5));
            // Reached, the same wait ends at once.
            fence.Signal(1).unwrap();
            fence.SetEventOnCompletion(1, event).unwrap();
            assert_eq!(wait_event(event, Duration::from_millis(20), Some(5), || None), Ok(0));
            let _ = CloseHandle(event);
        }
    }

    /// A removed device ends the wait at the first tick, with its reason,
    /// whatever the limit.
    #[test]
    fn a_removed_device_ends_the_wait_at_once() {
        // SAFETY: an event of our own, never set.
        let event = unsafe { CreateEventW(None, false, false, None) }.unwrap();
        let started = std::time::Instant::now();
        let ended = wait_event(event, Duration::from_millis(20), None, || Some("0x887A0005".into()));
        assert_eq!(ended, Err(Ended::Removed("0x887A0005".into())));
        assert!(started.elapsed() < Duration::from_secs(2));
        // SAFETY: as above.
        let _ = unsafe { CloseHandle(event) };
    }
}
