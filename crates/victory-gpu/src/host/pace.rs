//! Presents shown at an even pace (`VICTORY_PRESENT_PACE=0`: as they come,
//! as before): one that is ready early is held back, by a thread of its own,
//! until the frames' mean time since the one before it has passed.
//!
//! From trustno1-coder/VIctory-NVIDIA pull request 4635 (`0484229c`, thatblend),
//! written again on our `Presenter` (no Streamline, and FidelityFX here is the
//! upscaler alone: every present goes through our own swap chain).
//!
//! Why. The title presents on an even beat, but how much of the next frame's
//! work lies ahead of the present in the line of submissions alternates from
//! frame to frame, so the host's present is called early after little work
//! and late after much. MangoHud at the boat (runs 353-357): 53-55 % of the
//! frames 10 ms or more from the one before, a mean jump of 11 ms for a
//! 22 ms frame. Their measure (Windows, RTX 4090, driving, by `VICTORY_AB`):
//! 76 % -> 16 % of the frames 10 ms or more from the one before, the
//! slowest hundredth 10.6 -> 13.6 fps, the mean the same.
//!
//! What it does. The frame's copy into the back buffer is recorded and sent
//! where it was; only the call that shows it waits. A present that finds the
//! one before it still held shows that one first, at once, so at most one is
//! ever held and the back buffers keep their turn.
//!
//! What it costs: a frame held is shown up to three fifths of a frame later
//! than it could have been.

use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::clock::Instant;

use super::Host;

pub(super) fn on() -> bool {
    crate::toggled!("VICTORY_PRESENT_PACE")
}

/// A longer time between two presents is no frame (a load, a pause).
const NO_FRAME_NS: f64 = 250e6;
/// Presents the mean time between them is smoothed over.
const SMOOTH: f64 = 8.0;
/// The share of the mean that must have passed since the last one shown: a
/// little under all of it, so that what is held never adds up.
const SHARE: f64 = 0.97;
/// The most a present is held, as a share of the mean.
const HOLD_MOST: f64 = 0.6;
/// Less than this is not worth a thread's waking.
const LEAST_NS: f64 = 1e6;

/// How long a present that is ready now is held, in nanoseconds (0: shown
/// at once). `gap`: since the present before it was ready; `ago`: since one
/// was last shown; `mean`: the mean of the gaps, brought up to date here.
fn hold(mean: &mut f64, gap: Option<f64>, ago: Option<f64>) -> f64 {
    match gap {
        Some(gap) if gap > 0.0 && gap < NO_FRAME_NS => *mean = if *mean == 0.0 { gap } else { *mean + (gap - *mean) / SMOOTH },
        _ => {
            *mean = 0.0;
            return 0.0;
        }
    }
    let Some(ago) = ago else {
        return 0.0;
    };
    let hold = (*mean * SHARE - ago).min(*mean * HOLD_MOST);
    if hold < LEAST_NS { 0.0 } else { hold }
}

/// What a swap chain's presents keep for their pace.
#[derive(Default)]
pub(super) struct Pace {
    /// When the last present was ready, and when one was last shown.
    ready: Option<Instant>,
    shown: Option<Instant>,
    /// The mean time between presents being ready, in nanoseconds.
    mean: f64,
    /// The frame whose present is held, and when it is due.
    pub(super) held: Option<(u64, Instant)>,
    /// Since the last line: presents, those held, the time they were held
    /// in nanoseconds, and those shown early because the next one came.
    stats: [u64; 4],
    said: Option<Instant>,
    /// The time between the last two presents shown, in nanoseconds, and,
    /// since the last line: such times counted, those 10 ms or more from
    /// the one before, and the sum of the differences in microseconds (how
    /// even the pace is, logged with the switch on and off alike).
    gap: Option<f64>,
    jumps: [u64; 3],
    /// Whether the switch was on at the last present shown: when it changes
    /// (`VICTORY_AB`), what was counted is dropped, so a line is of one side.
    was_on: Option<bool>,
}

impl Pace {
    /// A present is ready at `now`: when it is to be shown, if later.
    pub(super) fn ready(&mut self, now: Instant) -> Option<Instant> {
        let since = |at: Option<Instant>| at.map(|at| now.saturating_duration_since(at).as_nanos() as f64);
        let hold = hold(&mut self.mean, since(self.ready.replace(now)), since(self.shown));
        self.stats[0] += 1;
        (hold > 0.0).then(|| now + Duration::from_nanos(hold as u64))
    }

    /// `frame`'s present is held until `due`.
    pub(super) fn hold(&mut self, frame: u64, due: Instant, now: Instant) {
        self.held = Some((frame, due));
        self.stats[1] += 1;
        self.stats[2] += due.saturating_duration_since(now).as_nanos() as u64;
    }

    /// The held present, if there is one: shown now, `early` if the next
    /// one came before it was due.
    pub(super) fn take(&mut self, early: bool) -> Option<u64> {
        let (frame, _) = self.held.take()?;
        self.stats[3] += u64::from(early);
        Some(frame)
    }

    /// A present was called at `now`.
    pub(super) fn shown(&mut self, now: Instant) {
        let is_on = on();
        if self.was_on.replace(is_on) != Some(is_on) {
            (self.stats, self.jumps, self.gap, self.said) = ([0; 4], [0; 3], None, Some(now));
        }
        let gap = self.shown.map(|at| now.saturating_duration_since(at).as_nanos() as f64).filter(|g| *g < NO_FRAME_NS);
        if let (Some(before), Some(gap)) = (self.gap, gap) {
            let jump = (gap - before).abs();
            self.jumps[0] += 1;
            self.jumps[1] += u64::from(jump >= 10e6);
            self.jumps[2] += (jump / 1e3) as u64;
        }
        self.gap = gap;
        self.shown = Some(now);
        let said = *self.said.get_or_insert(now);
        if now.saturating_duration_since(said) < Duration::from_secs(5) || self.stats[0] == 0 {
            return;
        }
        let [all, held, ns, early] = std::mem::take(&mut self.stats);
        let [gaps, far, us] = std::mem::take(&mut self.jumps);
        self.said = Some(now);
        tracing::info!(
            "presents shown at an even pace (VICTORY_PRESENT_PACE={}) in the last 5 s: {held} of {all} held back, {:.1} ms each in the mean, \
             {early} of them shown when the next one came; the presents were ready {:.1} ms apart in the mean; shown: {far} of {gaps} \
             10 ms or more from the time before ({:.1} %), {:.2} ms from one to the next in the mean",
            u8::from(is_on),
            if held == 0 { 0.0 } else { ns as f64 / held as f64 / 1e6 },
            self.mean / 1e6,
            if gaps == 0 { 0.0 } else { 100.0 * far as f64 / gaps as f64 },
            if gaps == 0 { 0.0 } else { us as f64 / gaps as f64 / 1e3 },
        );
    }
}

/// When the thread that shows held presents is to look, if it is.
static DUE: (Mutex<Option<Instant>>, Condvar) = (Mutex::new(None), Condvar::new());

/// The thread that shows held presents looks at `due`; `false` if there is
/// no such thread (the present is then shown at once, as without this).
pub(super) fn wake_at(due: Instant) -> bool {
    static STARTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let started = *STARTED.get_or_init(|| std::thread::Builder::new().name("victory-pace".into()).spawn(serve).is_ok());
    if started {
        *DUE.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(due);
        DUE.1.notify_one();
    }
    started
}

/// Shows each held present when it is due, for as long as the process runs.
fn serve() {
    let (lock, moved) = &DUE;
    loop {
        let due = {
            let mut due = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match due.take() {
                    Some(due) => break due,
                    None => due = moved.wait(due).unwrap_or_else(|e| e.into_inner()),
                }
            }
        };
        // (`sleep`, not the condition's time-out: it wakes within half a
        // millisecond, the other at the system timer's next tick.)
        let wait = due.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        // Held again meanwhile, for later (the one this was for was shown
        // when the next came): looked at again then.
        if let Some(later) = super::host().and_then(Host::show_held) {
            let mut due = lock.lock().unwrap_or_else(|e| e.into_inner());
            if due.is_none() {
                *due = Some(later);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_held_without_a_mean_or_after_a_pause() {
        let ms = 1e6;
        let mut mean = 0.0;
        // The first present, and the first after it: shown as they come.
        assert_eq!(hold(&mut mean, None, None), 0.0);
        assert_eq!(hold(&mut mean, Some(30.0 * ms), None), 0.0);
        assert_eq!(mean, 30.0 * ms);
        // A pause forgets the mean.
        assert_eq!(hold(&mut mean, Some(400.0 * ms), Some(400.0 * ms)), 0.0);
        assert_eq!(mean, 0.0);
    }

    #[test]
    fn an_early_present_is_held_and_a_late_one_is_not() {
        let ms = 1e6;
        let mut mean = 40.0 * ms;
        // Ready 20 ms after the last was shown: held to 97 % of the mean.
        let held = hold(&mut mean, Some(40.0 * ms), Some(20.0 * ms));
        assert!((held - 18.8 * ms).abs() < 0.01 * ms, "{held}");
        // Ready when the mean has passed: at once. Just short of it: at once too.
        assert_eq!(hold(&mut mean, Some(40.0 * ms), Some(41.0 * ms)), 0.0);
        assert_eq!(hold(&mut mean, Some(40.0 * ms), Some(38.5 * ms)), 0.0);
        // Never longer than three fifths of the mean.
        assert_eq!(hold(&mut mean, Some(40.0 * ms), Some(2.0 * ms)), 24.0 * ms);
    }

    /// Presents ready 25 and 50 ms apart in turn are shown some 37 ms apart,
    /// and none later than three fifths of a frame after it was ready.
    #[test]
    fn frames_ready_in_turn_early_and_late_are_shown_evenly() {
        let ms = 1e6;
        let (mut mean, mut now, mut ready, mut shown) = (0.0, 0.0, None::<f64>, None::<f64>);
        let mut gaps = Vec::new();
        for n in 0..200 {
            now += if n % 2 == 0 { 25.0 * ms } else { 50.0 * ms };
            let held = hold(&mut mean, ready.map(|at| now - at), shown.map(|at| now - at));
            ready = Some(now);
            // (Of the mean as it stands, which swings a little about 37.5 ms.)
            assert!(held <= 0.6 * mean + 1.0, "{held} {mean}");
            let at = now + held;
            if let Some(before) = shown
                && n >= 40
            {
                gaps.push(at - before);
            }
            shown = Some(at);
        }
        let (least, most) = gaps.iter().fold((f64::MAX, 0.0f64), |(lo, hi), &g| (lo.min(g), hi.max(g)));
        assert!(least > 35.0 * ms && most < 40.0 * ms, "{least} {most}");
    }
}
