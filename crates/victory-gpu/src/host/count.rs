//! The pipelines' count on the picture: while host pipelines are loaded or
//! made in numbers (the start of a run, a world's first frames, a place seen
//! for the first time), a small box at the top of the picture, in its middle,
//! says how many are done of how many, with a bar; gone a moment after the
//! last one (`VICTORY_PIPELINE_COUNT=0`: never shown).
//!
//! The title is not held, and neither is its input: the box only tells why
//! the first frames lack draws or stutter, and for how long they still will
//! (iceboerg00/larp-amd 122dec1db7, `pipeline/make.rs`, shows such a count,
//! "Loading pipelines from the cache n / N", and holds the title until it is
//! through: its presses were swallowed for 13 to 90 s in scripted runs here).
//!
//! Not the diagnostics panel ([`super::panel`]), whose canvas and buffers it
//! uses: it does not depend on `VICTORY_PANEL` or F3. While no pipeline
//! waits, a frame costs one load of a counter.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

use super::panel::{BAR_BG, BAR_FILL_HI, BG, BORDER, Buffers, Canvas, GLYPH, LABEL, MUTED, WHITE};
use super::{Host, HostList};

/// The box in logical dots ([`super::panel::scale`] pixels each).
const BASE: (u32, u32) = (360, 46);
/// A glyph's dot in the box's dots.
const PX: u32 = 2;
/// Below the picture's top edge, in logical dots.
const TOP: u32 = 10;

/// The box comes up once this many pipelines wait at once (a handful made
/// in passing, as when a menu opens, is not worth a box)...
const FROM: u64 = 32;
/// ... stays for this long after the last one is done, showing the full
/// count...
const LINGER: Duration = Duration::from_millis(1500);
/// ... and its text is made again at most this often.
const EVERY: Duration = Duration::from_millis(100);

/// `VICTORY_PIPELINE_COUNT=0`: no count on the picture.
fn asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_COUNT").is_none_or(|v| v != "0"))
}

/// What the box says: pipelines done and to do of the stretch shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Said {
    done: u64,
    of: u64,
}

/// The stretch being shown: from the first pipeline queued after the
/// workers were last idle to the moment they are idle again.
#[derive(Default)]
struct Stretch {
    /// Pipelines done with and queued when the stretch began.
    base: Option<(u64, u64)>,
    /// When the workers were last seen with nothing waiting.
    idle_since: Option<Instant>,
}

impl Stretch {
    /// What to show at `now` for the counters `(done, queued, waiting)`
    /// since the start, if anything.
    fn at(&mut self, (done, queued, waiting): (u64, u64, u64), now: Instant) -> Option<Said> {
        if waiting == 0 {
            let (_, base_queued) = self.base?;
            let since = *self.idle_since.get_or_insert(now);
            if now.duration_since(since) >= LINGER {
                (self.base, self.idle_since) = (None, None);
                return None;
            }
            let of = queued - base_queued;
            return Some(Said { done: of, of });
        }
        self.idle_since = None;
        if self.base.is_none() {
            if waiting < FROM {
                return None;
            }
            // (Those waiting now are the stretch's first.)
            self.base = Some((done, queued - waiting));
        }
        let (base_done, base_queued) = self.base?;
        let of = queued.saturating_sub(base_queued);
        Some(Said { done: done.saturating_sub(base_done).min(of), of })
    }
}

/// The box's picture.
fn paint(said: Said) -> Canvas {
    let mut c = Canvas::new(BASE.0, BASE.1, BG);
    c.border(0, 0, BASE.0, BASE.1, BORDER);
    let step = (GLYPH.0 + 1) * PX;
    c.text(12, 9, PX, LABEL, "PIPELINES");
    let count = format!("{} / {}", said.done, said.of);
    let x = BASE.0.saturating_sub(12 + count.len() as u32 * step);
    c.text(x, 9, PX, if said.done == said.of { MUTED } else { WHITE }, &count);
    let (bar_x, bar_y, bar_w, bar_h) = (12, 30, BASE.0 - 24, 6);
    c.rect(bar_x, bar_y, bar_w, bar_h, BAR_BG);
    let filled = (u64::from(bar_w) * said.done).checked_div(said.of).unwrap_or(0) as u32;
    c.rect(bar_x, bar_y, filled.min(bar_w), bar_h, BAR_FILL_HI);
    c
}

/// The count of a presenter.
#[derive(Default)]
pub(super) struct Count {
    stretch: Stretch,
    said: Option<Said>,
    written: Option<Instant>,
    buffers: Option<Buffers>,
    failed: bool,
}

impl Count {
    /// Records the copy of the box onto `back`, a buffer of the swap chain of
    /// that size and format in the state to be copied into, if there is
    /// something to show.
    pub(super) fn draw(
        &mut self,
        host: &Host,
        list: &HostList,
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
    ) {
        if self.failed || !asked() {
            return;
        }
        let counters = crate::pipeline::pipelines_progress();
        if counters.2 == 0 && self.stretch.base.is_none() {
            return;
        }
        let now = Instant::now();
        let Some(said) = self.stretch.at(counters, now) else {
            self.said = None;
            return;
        };
        // Not the title's: the frame recorder leaves it out.
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        let scale = super::panel::scale(height);
        if self.buffers.as_ref().is_none_or(|b| (b.format, b.scale) != (format, scale)) {
            // (What the card may still read stays: a picture's size changes once or twice in a run.)
            std::mem::forget(self.buffers.take());
            self.buffers = Buffers::new(host, format, scale, BASE);
            self.failed = self.buffers.is_none();
            (self.said, self.written) = (None, None);
        }
        let Some(buffers) = &mut self.buffers else { return };
        let due = self.written.is_none_or(|t| now.duration_since(t) >= EVERY) || said.done == said.of;
        if self.said != Some(said) && due {
            buffers.write(&paint(said));
            (self.said, self.written) = (Some(said), Some(now));
        }
        if self.said.is_none() {
            return;
        }
        let box_width = BASE.0 * scale;
        buffers.copy(list, back, (width.saturating_sub(box_width) / 2, TOP * scale), (width, height));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handful_shows_nothing_and_a_batch_shows_its_own_count() {
        let mut stretch = Stretch::default();
        let t = Instant::now();
        // Nothing waits, nothing was shown.
        assert_eq!(stretch.at((40, 40, 0), t), None);
        // A few made in passing.
        assert_eq!(stretch.at((40, 45, 5), t), None);
        assert_eq!(stretch.at((45, 45, 0), t), None);
        // A batch: counted from where it began, not from the start.
        assert_eq!(stretch.at((45, 2045, 2000), t), Some(Said { done: 0, of: 2000 }));
        assert_eq!(stretch.at((1045, 2545, 1500), t), Some(Said { done: 1000, of: 2500 }));
        // Fewer than a batch still waiting: it stays to its end.
        assert_eq!(stretch.at((2540, 2545, 5), t), Some(Said { done: 2495, of: 2500 }));
    }

    #[test]
    fn the_full_count_stays_a_moment_and_then_goes() {
        let mut stretch = Stretch::default();
        let t = Instant::now();
        assert_eq!(stretch.at((0, 100, 100), t), Some(Said { done: 0, of: 100 }));
        assert_eq!(stretch.at((100, 100, 0), t), Some(Said { done: 100, of: 100 }));
        assert_eq!(stretch.at((100, 100, 0), t + LINGER / 2), Some(Said { done: 100, of: 100 }));
        // More come before it went: the same stretch goes on.
        assert_eq!(stretch.at((100, 150, 50), t + LINGER / 2), Some(Said { done: 100, of: 150 }));
        assert_eq!(stretch.at((150, 150, 0), t + LINGER), Some(Said { done: 150, of: 150 }));
        assert_eq!(stretch.at((150, 150, 0), t + LINGER + LINGER / 2), Some(Said { done: 150, of: 150 }));
        assert_eq!(stretch.at((150, 150, 0), t + 2 * LINGER), None);
        // Gone: the next batch begins anew.
        assert_eq!(stretch.at((150, 190, 40), t + 3 * LINGER), Some(Said { done: 0, of: 40 }));
    }

    #[test]
    fn the_box_is_painted_with_its_bar() {
        let half = paint(Said { done: 50, of: 100 });
        let pitch = (BASE.0 * 4).next_multiple_of(256) as usize;
        let packed = half.pack(1, windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM, pitch);
        let at = |x: u32, y: u32| {
            let i = y as usize * pitch + x as usize * 4;
            [packed[i], packed[i + 1], packed[i + 2]]
        };
        assert_eq!(at(0, 0), BORDER);
        // The bar: filled to its middle.
        assert_eq!(at(20, 32), BAR_FILL_HI);
        assert_eq!(at(BASE.0 - 20, 32), BAR_BG);
        // No pipelines at all: an empty bar, no division by nothing.
        let none = paint(Said { done: 0, of: 0 });
        assert_eq!(none.pack(1, windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM, pitch).len(), packed.len());
    }
}
