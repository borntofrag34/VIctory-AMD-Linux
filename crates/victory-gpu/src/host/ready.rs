//! Buffers for windows of title memory, made and mapped ahead
//! (`VICTORY_WINDOWS_AHEAD=1`; off by default).
//!
//! A window of title memory outside buffers gets a copy in a shared buffer
//! the first time a list names it (`crate::shadow::loose`). New memory is
//! handed out only once the card has mapped it ([`super::mapped`]: a small
//! copy on a queue of ours, waited for), and under vkd3d-proton that wait
//! ends late while the drawing queue is full: 1.6 ms a time at 148 s of the
//! boat save at 3840x2160, 8.3 to 8.7 ms a time at 150 and 152 s (issue #131,
//! timelines cmp-i131-w1-win). The thread that waits is one that records a
//! list, and it holds the windows' table meanwhile: coming to the pool,
//! where 50 to 120 windows are made a second, the list threads, the views'
//! threads and the heap pass stood 95 ms a frame at that table (49 waits),
//! which is most of the pool's long list calls (124 of 135 ms a frame).
//! Making the window with the table let go (`VICTORY_WINDOW_MAKE_FREE=1`)
//! moves the wait to the mapping's own lock and gains nothing
//! (cmp-i131-w2-free); not waiting at all (`VICTORY_WAIT_RESIDENT=0`) hung
//! the card 30 s into its run (cmp-i131-w3-nores).
//!
//! Here a thread of its own keeps buffers of the sizes asked for lately made
//! and mapped: as many as were asked for in the last quarter of a second
//! ([`Wants::target`]), at least [`FLOOR`], at most [`MOST`] bytes a size.
//! Several are made in a round and waited for once. A window takes one that
//! is ready ([`take`]); when none is, it makes its own as before.
//!
//! A buffer taken is as one just made: new memory, never named by a list,
//! its mapping waited for.
//!
//! Measured (boat save at 3840x2160, preset B, by turns, two runs a side,
//! cmp-i131-b1, b2): the table's wait is gone (0 at 148, 150 and 152 s; 2.6
//! to 6.2 buffers a frame taken ready, 0 to 0.2 asks that found none, 108 to
//! 176 MB kept ready meanwhile), and the frame rate is the same: pool 24.3 ->
//! 24.1 fps, cafe 40.9 -> 41.0, interview 49.1 -> 49.3, boat 37.1 -> 37.3
//! (p90 low 32.5 -> 33.2). Those waits were not on the chain that paces the
//! frame: of the pool's long list calls 1.7 ms a frame lie on it. What does
//! lie on it at 148 s is the same wait taken by the heap pass's threads for
//! the buffers they make (`shared_buffer` and `uav_buffer` for title
//! buffers' copies, 21 waits a frame, 22 ms at a time), which this does not
//! cover: their sizes are any. Hence off by default.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

/// Buffers kept of a size asked for lately, whatever was asked.
const FLOOR: usize = 2;
/// The most bytes kept ready of one size.
const MOST: u64 = 128 << 20;
/// The largest buffer kept ready (a window is 4 or 8 MiB, a bridge up to 8).
const LARGEST: u64 = 16 << 20;
/// The sizes kept at once; another size makes its own buffers.
const SIZES: usize = 8;
/// Half of the time whose asks set how many are kept.
const HALF: Duration = Duration::from_millis(125);
/// The most bytes made in one round, so that a round's buffers are not long
/// in coming.
const ROUND: u64 = 64 << 20;
/// Halves without an ask after which a size keeps [`FLOOR`] only, and after
/// which it is forgotten with its buffers.
const QUIET: [u32; 2] = [16, 240];

/// `VICTORY_WINDOWS_AHEAD=1` (A/B-able by that name in a diagnostics build).
pub(crate) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_WINDOWS_AHEAD") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_WINDOWS_AHEAD").is_some_and(|v| v == "1"))
}

/// What is asked of one size: the asks of this half and of the one before,
/// and the halves since the last ask.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct Asks {
    now: u64,
    before: u64,
    quiet: u32,
}

/// The sizes asked for lately.
#[derive(Default)]
struct Wants(BTreeMap<u64, Asks>);

impl Wants {
    /// A buffer of `size` bytes is asked for. `false`: not a size kept.
    fn ask(&mut self, size: u64) -> bool {
        if size == 0 || size > LARGEST {
            return false;
        }
        if !self.0.contains_key(&size) && self.0.len() >= SIZES {
            return false;
        }
        let asks = self.0.entry(size).or_default();
        asks.now += 1;
        asks.quiet = 0;
        true
    }

    /// A half has passed. The sizes forgotten.
    fn turn(&mut self) -> Vec<u64> {
        for asks in self.0.values_mut() {
            asks.quiet = if asks.now == 0 { asks.quiet + 1 } else { 0 };
            asks.before = asks.now;
            asks.now = 0;
        }
        let gone: Vec<u64> = self.0.iter().filter(|(_, a)| a.quiet >= QUIET[1]).map(|(size, _)| *size).collect();
        for size in &gone {
            self.0.remove(size);
        }
        gone
    }

    /// How many buffers of `size` bytes are kept ready.
    fn target(&self, size: u64) -> usize {
        let Some(asks) = self.0.get(&size) else { return 0 };
        let most = ((MOST / size.max(1)) as usize).max(FLOOR);
        if asks.quiet >= QUIET[0] {
            return FLOOR;
        }
        ((asks.now + asks.before) as usize).clamp(FLOOR, most)
    }

    /// What a round makes, given how many are `ready` of each size: (size,
    /// buffers), the sizes most short of their target first, [`ROUND`] bytes
    /// at most.
    fn round(&self, ready: impl Fn(u64) -> usize) -> Vec<(u64, usize)> {
        let mut short: Vec<(u64, usize)> =
            self.0.keys().map(|&size| (size, self.target(size).saturating_sub(ready(size)))).filter(|s| s.1 > 0).collect();
        short.sort_by_key(|&(size, n)| std::cmp::Reverse(n as u64 * size));
        let mut bytes = 0;
        let mut out = Vec::new();
        for (size, n) in short {
            let n = n.min(((ROUND - bytes) / size) as usize);
            if n > 0 {
                bytes += n as u64 * size;
                out.push((size, n));
            }
        }
        out
    }
}

/// A buffer made ahead and where the CPU has it.
struct Made(ID3D12Resource, usize);

// SAFETY: a buffer nothing names yet, handed from the thread that made it
// to the one that takes it.
unsafe impl Send for Made {}

#[derive(Default)]
struct Stock {
    wants: Wants,
    ready: BTreeMap<u64, Vec<Made>>,
    started: bool,
}

static STOCK: OnceLock<Mutex<Stock>> = OnceLock::new();
static WAKE: Condvar = Condvar::new();

fn stock() -> MutexGuard<'static, Stock> {
    STOCK.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Since the last frame-rate line: buffers taken ready, asks that found
/// none, buffers made ahead, rounds, microseconds the rounds waited for the
/// mapping.
static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// A buffer of `size` bytes that is ready, as [`super::Host::shared_buffer`]
/// gives one. `None`: off, not a size kept, or none ready: the caller makes
/// its own.
pub(crate) fn take(size: u64) -> Option<(ID3D12Resource, *mut u8)> {
    if !on() {
        return None;
    }
    let made = {
        let mut stock = stock();
        if !stock.wants.ask(size) {
            return None;
        }
        if !stock.started {
            stock.started = true;
            if let Err(e) = std::thread::Builder::new().name("victory-windows-ahead".into()).spawn(worker) {
                tracing::warn!(error = %e, "no thread to make windows' buffers ahead (VICTORY_WINDOWS_AHEAD=1): each is made when asked for");
            }
        }
        stock.ready.get_mut(&size).and_then(Vec::pop)
    };
    WAKE.notify_one();
    STATS[usize::from(made.is_none())].fetch_add(1, Ordering::Relaxed);
    made.map(|Made(buffer, data)| (buffer, data as *mut u8))
}

fn worker() {
    let Some(host) = super::host() else { return };
    let mut turned = crate::clock::Instant::now();
    loop {
        let plan = {
            let mut stock = stock();
            loop {
                if turned.elapsed() >= HALF {
                    turned = crate::clock::Instant::now();
                    for size in stock.wants.turn() {
                        stock.ready.remove(&size);
                    }
                    // (Above what a quiet size keeps: given back.)
                    let Stock { wants, ready, .. } = &mut *stock;
                    for (size, made) in ready.iter_mut() {
                        if wants.0.get(size).is_some_and(|a| a.quiet >= QUIET[0]) {
                            made.truncate(FLOOR);
                        }
                    }
                }
                let Stock { wants, ready, .. } = &*stock;
                let plan = wants.round(|size| ready.get(&size).map_or(0, Vec::len));
                if !plan.is_empty() {
                    break plan;
                }
                // Nothing to make: until an ask, or the half's end while
                // sizes are kept.
                stock = if stock.wants.0.is_empty() {
                    WAKE.wait(stock).unwrap_or_else(|e| e.into_inner())
                } else {
                    WAKE.wait_timeout(stock, HALF).unwrap_or_else(|e| e.into_inner()).0
                };
            }
        };
        let _round = crate::timeline::span("windows' buffers made ahead: a round");
        let mut made: Vec<(u64, Made)> = Vec::new();
        for (size, n) in plan {
            for _ in 0..n {
                match host.shared_buffer_made(size, false) {
                    Some((buffer, data)) => made.push((size, Made(buffer, data as usize))),
                    None => break,
                }
            }
        }
        if made.is_empty() {
            // (No memory: not again at once.)
            std::thread::sleep(HALF);
            continue;
        }
        let started = crate::clock::Instant::now();
        if !host.mapped_wait() {
            // Not known to be mapped: not handed out.
            drop(made);
            std::thread::sleep(HALF);
            continue;
        }
        STATS[4].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        STATS[3].fetch_add(1, Ordering::Relaxed);
        STATS[2].fetch_add(made.len() as u64, Ordering::Relaxed);
        let mut stock = stock();
        for (size, buffer) in made {
            // (A size forgotten meanwhile: its buffers go.)
            if stock.wants.0.contains_key(&size) {
                stock.ready.entry(size).or_default().push(buffer);
            }
        }
    }
}

/// For the log, over `frames` frames.
pub(super) fn log(frames: f64) {
    let t: Vec<f64> = STATS.iter().map(|s| s.swap(0, Ordering::Relaxed) as f64).collect();
    if t.iter().all(|&v| v == 0.0) {
        return;
    }
    let (kept, bytes) = {
        let stock = stock();
        let kept: usize = stock.ready.values().map(Vec::len).sum();
        let bytes: u64 = stock.ready.iter().map(|(size, made)| size * made.len() as u64).sum();
        (kept, bytes)
    };
    tracing::info!(
        "windows' buffers made ahead per frame (VICTORY_WINDOWS_AHEAD=1): {:.2} taken ready, {:.2} asks found none and made their own; \
         {:.2} made ahead in {:.2} rounds, {:.2} ms a round waiting for their mapping; {kept} ready now, {} MB",
        t[0] / frames,
        t[1] / frames,
        t[2] / frames,
        t[3] / frames,
        if t[3] > 0.0 { t[4] / t[3] / 1000.0 } else { 0.0 },
        bytes >> 20,
    );
}

#[cfg(test)]
mod tests {
    use super::{Asks, FLOOR, LARGEST, MOST, QUIET, ROUND, SIZES, Wants};

    const MIB: u64 = 1 << 20;

    #[test]
    fn as_many_are_kept_as_were_asked_for_in_two_halves() {
        let mut wants = Wants::default();
        assert_eq!(wants.target(4 * MIB), 0);
        assert!(wants.ask(4 * MIB));
        assert_eq!(wants.target(4 * MIB), FLOOR);
        for _ in 0..9 {
            wants.ask(4 * MIB);
        }
        assert_eq!(wants.target(4 * MIB), 10);
        wants.turn();
        for _ in 0..5 {
            wants.ask(4 * MIB);
        }
        assert_eq!(wants.target(4 * MIB), 15);
        wants.turn();
        assert_eq!(wants.target(4 * MIB), 5);
        wants.turn();
        assert_eq!(wants.target(4 * MIB), FLOOR);
        // Never more than `MOST` bytes of a size.
        for _ in 0..1000 {
            wants.ask(4 * MIB);
        }
        assert_eq!(wants.target(4 * MIB), (MOST / (4 * MIB)) as usize);
    }

    #[test]
    fn a_quiet_size_keeps_the_floor_and_is_forgotten_later() {
        let mut wants = Wants::default();
        for _ in 0..40 {
            wants.ask(8 * MIB);
        }
        // (The half of the asks is not a quiet one.)
        for _ in 0..QUIET[0] + 1 {
            assert!(wants.turn().is_empty());
        }
        assert_eq!(wants.target(8 * MIB), FLOOR);
        assert_eq!(wants.0[&(8 * MIB)], Asks { now: 0, before: 0, quiet: QUIET[0] });
        let mut gone = Vec::new();
        for _ in 0..QUIET[1] {
            gone.extend(wants.turn());
        }
        assert_eq!(gone, [8 * MIB]);
        assert_eq!(wants.target(8 * MIB), 0);
    }

    #[test]
    fn only_some_sizes_are_kept() {
        let mut wants = Wants::default();
        assert!(!wants.ask(0));
        assert!(!wants.ask(LARGEST + 1));
        for i in 1..=SIZES as u64 {
            assert!(wants.ask(i * MIB));
        }
        assert!(!wants.ask(15 * MIB));
        assert!(wants.ask(MIB));
    }

    #[test]
    fn a_round_makes_what_is_short_the_shortest_first_within_its_bytes() {
        let mut wants = Wants::default();
        for _ in 0..6 {
            wants.ask(4 * MIB);
        }
        for _ in 0..3 {
            wants.ask(8 * MIB);
        }
        // Nothing ready: 24 MiB short of each; the first in the order of sizes.
        assert_eq!(wants.round(|_| 0), [(4 * MIB, 6), (8 * MIB, 3)]);
        assert_eq!(wants.round(|size| if size == 4 * MIB { 5 } else { 0 }), [(8 * MIB, 3), (4 * MIB, 1)]);
        assert_eq!(wants.round(|size| if size == 4 * MIB { 6 } else { 3 }), []);
        // More than a round's bytes: the rest in the next round.
        for _ in 0..20 {
            wants.ask(4 * MIB);
        }
        assert_eq!(wants.round(|_| 0), [(4 * MIB, (ROUND / (4 * MIB)) as usize)]);
    }
}
