//! A clock for our own timings that is cheap to read under Wine.
//!
//! `std::time::Instant::now` is `QueryPerformanceCounter`, which Proton's
//! Wine answers with a system call into its Unix side (about 76 ns here,
//! a Ryzen 9 9900X). The counts and timings of the diagnostics build read
//! the clock about twice a list call, a hundred thousand times a frame at
//! the car park: 5.6 % of the samples of the eight threads that translate
//! list calls and 2.8 % of the submitting thread's (`VICTORY_PROFILE`, run
//! 955; issue #111).
//!
//! [`Instant`] has the standard one's calls and is nanoseconds since the
//! first reading. Under Wine on a processor whose time stamp counter runs
//! at one rate whatever the core does (CPUID 8000_0007h EDX bit 8), a
//! reading is that counter, scaled by a rate measured once against the
//! standard clock over 10 ms. Anywhere else, and with
//! `VICTORY_TSC_CLOCK=0`, it is the standard clock: on Windows itself that
//! one is already read without a system call.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// A moment: nanoseconds since the first reading of the process.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct Instant(u64);

#[allow(dead_code)]
impl Instant {
    #[inline]
    pub(crate) fn now() -> Self {
        Self(nanos())
    }

    #[inline]
    pub(crate) fn elapsed(&self) -> Duration {
        Duration::from_nanos(nanos().saturating_sub(self.0))
    }

    /// As the standard one's since Rust 1.60: zero if `earlier` is later.
    #[inline]
    pub(crate) fn duration_since(&self, earlier: Instant) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }

    #[inline]
    pub(crate) fn saturating_duration_since(&self, earlier: Instant) -> Duration {
        self.duration_since(earlier)
    }

    #[inline]
    pub(crate) fn checked_duration_since(&self, earlier: Instant) -> Option<Duration> {
        self.0.checked_sub(earlier.0).map(Duration::from_nanos)
    }

    #[inline]
    pub(crate) fn checked_add(&self, d: Duration) -> Option<Instant> {
        self.0.checked_add(u64::try_from(d.as_nanos()).ok()?).map(Instant)
    }

    #[inline]
    pub(crate) fn checked_sub(&self, d: Duration) -> Option<Instant> {
        self.0.checked_sub(u64::try_from(d.as_nanos()).ok()?).map(Instant)
    }
}

impl std::ops::Add<Duration> for Instant {
    type Output = Instant;
    #[inline]
    fn add(self, d: Duration) -> Instant {
        Instant(self.0.saturating_add(d.as_nanos().min(u128::from(u64::MAX)) as u64))
    }
}

impl std::ops::AddAssign<Duration> for Instant {
    #[inline]
    fn add_assign(&mut self, d: Duration) {
        *self = *self + d;
    }
}

impl std::ops::Sub<Duration> for Instant {
    type Output = Instant;
    #[inline]
    fn sub(self, d: Duration) -> Instant {
        Instant(self.0.saturating_sub(d.as_nanos().min(u128::from(u64::MAX)) as u64))
    }
}

impl std::ops::SubAssign<Duration> for Instant {
    #[inline]
    fn sub_assign(&mut self, d: Duration) {
        *self = *self - d;
    }
}

impl std::ops::Sub<Instant> for Instant {
    type Output = Duration;
    #[inline]
    fn sub(self, earlier: Instant) -> Duration {
        self.duration_since(earlier)
    }
}

/// Nanoseconds a counter tick, times 2^32; 0: not measured yet, 1: the
/// standard clock is read instead.
static RATE: AtomicU64 = AtomicU64::new(0);
/// The counter at the first reading.
static BASE: AtomicU64 = AtomicU64::new(0);
const STANDARD: u64 = 1;

#[inline]
fn nanos() -> u64 {
    let rate = RATE.load(Relaxed);
    if rate > STANDARD {
        return ((u128::from(counter().wrapping_sub(BASE.load(Relaxed))) * u128::from(rate)) >> 32) as u64;
    }
    slow(rate)
}

/// The standard clock since the first reading; before that, the choice
/// between the two, once.
#[cold]
fn slow(rate: u64) -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    if rate == 0 {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let epoch = *EPOCH.get_or_init(std::time::Instant::now);
            let chosen = if counted() { measure(epoch) } else { None };
            match chosen {
                Some((base, rate)) => {
                    BASE.store(base, Relaxed);
                    RATE.store(rate, Relaxed);
                }
                None => RATE.store(STANDARD, Relaxed),
            }
        });
        return nanos();
    }
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
}

/// The counter's value `epoch` had and its rate: two pairs of readings
/// 10 ms apart, each of the counter around one of the standard clock.
fn measure(epoch: std::time::Instant) -> Option<(u64, u64)> {
    let pair = || {
        let before = counter();
        let at = epoch.elapsed().as_nanos() as u64;
        let after = counter();
        (before / 2 + after / 2, at)
    };
    let (c0, n0) = pair();
    std::thread::sleep(Duration::from_millis(10));
    let (c1, n1) = pair();
    let (ticks, ns) = (c1.checked_sub(c0)?, n1.checked_sub(n0)?);
    if ticks < 1_000_000 || ns < 1_000_000 {
        return None;
    }
    let rate = ((u128::from(ns) << 32) / u128::from(ticks)) as u64;
    // The counter when the standard clock read zero.
    let back = ((u128::from(n0) << 32) / u128::from(rate.max(1))) as u64;
    (rate > STANDARD).then(|| (c0.wrapping_sub(back), rate))
}

/// Whether readings are the processor's counter: under Wine, with a counter
/// of one rate, unless `VICTORY_TSC_CLOCK=0`.
fn counted() -> bool {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        if std::env::var_os("VICTORY_TSC_CLOCK").is_some_and(|v| v == "0") {
            return false;
        }
        let leaves = std::arch::x86_64::__cpuid(0x8000_0000).eax;
        leaves >= 0x8000_0007 && std::arch::x86_64::__cpuid(0x8000_0007).edx & (1 << 8) != 0 && crate::pipeline::on_wine()
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        false
    }
}

#[inline]
fn counter() -> u64 {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: the instruction every x86-64 processor has.
    unsafe {
        std::arch::x86_64::_rdtsc()
    }
    #[cfg(not(target_arch = "x86_64"))]
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readings_go_forward_and_agree_with_the_standard_clock() {
        let (a, std_a) = (Instant::now(), std::time::Instant::now());
        std::thread::sleep(Duration::from_millis(50));
        let (b, std_b) = (Instant::now(), std::time::Instant::now());
        assert!(b > a);
        let (ours, theirs) = ((b - a).as_secs_f64(), (std_b - std_a).as_secs_f64());
        assert!((ours - theirs).abs() < theirs * 0.01, "{ours} against {theirs}");
        assert_eq!(a.duration_since(b), Duration::ZERO);
        assert_eq!(b.checked_duration_since(a), Some(b - a));
        assert_eq!(a.checked_duration_since(b), None);
        assert_eq!((a + Duration::from_millis(5)) - a, Duration::from_millis(5));
        assert!(a.elapsed() >= b - a);
    }
}
