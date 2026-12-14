//! The title's job workers woken when its main thread waits for a task
//! graph (`VICTORY_JOIN_WAKE`; issue #151 point 2).
//!
//! Ported from VictoryX-dev/Revive PR #106 (9f969e8,
//! `runtime/crates/vx-hle/src/joinwake.rs`, with Szabolcs05), itself from
//! MrEikka/jaxe `crates/jaxe-hle/src/joinwake.rs`
//! (<https://git.gtahub.st/MrEikka/jaxe>); both GPL-3.0-or-later, as this
//! repository. Only that part of #106: its `FEED_DIRECT` is ours another way
//! (`VICTORY_PORT_CONSTANTS=1`), and its spin in the title's waits is left out.
//!
//! **What.** When the title's main thread enters a task-graph join
//! (`TaskGraph_WaitAndReset`, +0x5098940) with the graph not done, the title's
//! own wake loop (`Job_PoolWakeWorkers`, +0x4da4240) is called for job pools 0
//! and 1, asking for `min(busy + queued, workers)` workers: it signals that many
//! minus those whose busy flag is set, the sleeping ones first found.
//!
//! **Why (their reading).** The title wakes `min(ceil(weight / 16), workers)`
//! minus the workers whose busy flag is set, and a worker's flag is set at its
//! `SetEvent`, before its thread runs: a woken worker that has not run yet
//! stands for a queued job while others sleep, and nothing looks again while
//! the main thread waits. No job runs that would not, no order changes: only
//! when the same workers wake.
//!
//! **Modes** (`VICTORY_JOIN_WAKE`): unset, on at 12 or more logical
//! processors as in Revive (`1`), else off; `0` (or `off`): nothing placed,
//! the title as it is; `report`: the hooks count and nothing is woken; `1`
//! (or `on`): as above; `all`: every worker of pools 0 and 1 asked for. With
//! `VICTORY_AB` naming `VICTORY_JOIN_WAKE` (diagnostics builds) the hooks are
//! placed whatever the variable says, and its phases switch between counting
//! (`report`) and waking (`1`, or `all` if the variable says so).
//!
//! **The line.** Every 5 s while placed, one line per side seen (not waking:
//! `report` or a `VICTORY_AB` phase with the switch off; waking): the main
//! thread's joins with the graph not done, those that found work queued in
//! pool 0 or 1 while one of its workers slept, the joins ended, the time they
//! held the main thread (total, its share of the 5 s, mean, how many over
//! 12 ms), the same for those that found queued work, and the wake calls and
//! workers asked for.
//!
//! **Checks.** On the retail build only, and only if every place below holds
//! the bytes this build has (read again from the executable here: the join
//! and the wake loop whole, the pool maker and the pool's set-up that give
//! the offsets read, the queue-empty test, the world join's call that names
//! the main thread); otherwise nothing is written and a line says so.
//!
//! **Changed from Revive.** The end of the join (+0x5098990, inside the
//! function, where the stack is 16-byte aligned) goes through
//! `callhook::hook_inside`, whose thunk aligns the stack for our routine: the
//! entry hook's thunk Revive uses there would call it 8 bytes off. The line
//! comes in every mode, split by side, and also counts the length of the
//! joins that found work queued.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::AtomicU64;
use std::time::Duration;

/// From this many logical processors on, unset means `1` (Revive's rule).
const AUTO_FROM_THREADS: usize = 12;

/// `TaskGraph_WaitAndReset(graph)`, whole (to its last `jmp rax`): `push rsi;
/// sub rsp, 0x20` (the prologue hooked); the pending count at +0x48; when it
/// is not 0, bit 31 set by `lock xadd` and the graph's event (+0x50) waited
/// for; then `mov dword [rcx+0x48], 0` (+0x50 here: the join's end, reached
/// by the `je` at +0x3c and after the wait) and a jump back to the reset.
const JOIN: usize = 0x0509_8940;
const JOIN_BYTES: [u8; 0x61] = [
    0x56, 0x48, 0x83, 0xec, 0x20, 0x8b, 0x41, 0x48, 0x85, 0xc0, 0x75, 0x24, 0xc6, 0x81, 0xc1, 0x00,
    0x00, 0x00, 0x00, 0x48, 0x8d, 0x15, 0x56, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x01, 0x48, 0x8b, 0x40,
    0x40, 0x48, 0x39, 0xd0, 0x75, 0x33, 0x48, 0x83, 0xc4, 0x20, 0x5e, 0xe9, 0x40, 0x00, 0x00, 0x00,
    0xb8, 0x00, 0x00, 0x00, 0x80, 0xf0, 0x0f, 0xc1, 0x41, 0x48, 0x85, 0xc0, 0x74, 0x12, 0x48, 0x8b,
    0x41, 0x50, 0x48, 0x89, 0xce, 0x48, 0x89, 0xc1, 0xe8, 0x43, 0xfb, 0x0d, 0xfb, 0x48, 0x89, 0xf1,
    0xc7, 0x41, 0x48, 0x00, 0x00, 0x00, 0x00, 0xeb, 0xb3, 0x48, 0x83, 0xc4, 0x20, 0x5e, 0x48, 0xff,
    0xe0,
];
/// The join's prologue, hooked: `push rsi; sub rsp, 0x20`.
const JOIN_PROLOGUE: usize = 5;
/// The join's end in it: `mov dword [rcx+0x48], 0` (rcx = the graph).
const JOIN_END: usize = 0x50;
const JOIN_END_LEN: usize = 7;
/// `Job_PoolWakeWorkers(pool, asked)`, whole (it is called): `asked` capped at
/// the workers, less every worker's busy flag (+0x10 of its 0x40 bytes); then
/// for each worker whose flag is 0, the flag set and its event (+0x18)
/// signalled, until none is left to ask for.
const WAKE: usize = 0x04da_4240;
const WAKE_BYTES: [u8; 150] = [
    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x20, 0x8b, 0x71, 0x14, 0x48, 0x85, 0xf6,
    0x74, 0x79, 0x48, 0x8b, 0x01, 0x39, 0xf2, 0x49, 0x89, 0xf0, 0x0f, 0x4d, 0xd6, 0x49, 0xc1, 0xe0,
    0x06, 0x45, 0x31, 0xc9, 0x66, 0x66, 0x66, 0x2e, 0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x46, 0x8b, 0x54, 0x08, 0x10, 0x49, 0x83, 0xc1, 0x40, 0x44, 0x29, 0xd2, 0x4d, 0x39, 0xc8, 0x75,
    0xef, 0x85, 0xd2, 0x7e, 0x46, 0xbf, 0x01, 0x00, 0x00, 0x00, 0xbb, 0x10, 0x00, 0x00, 0x00, 0x48,
    0x8b, 0x01, 0x44, 0x8b, 0x04, 0x18, 0x45, 0x85, 0xc0, 0x75, 0x20, 0xc7, 0x04, 0x18, 0x01, 0x00,
    0x00, 0x00, 0xff, 0xca, 0x49, 0x89, 0xce, 0x48, 0x8b, 0x44, 0x18, 0x08, 0x89, 0xd5, 0x48, 0x89,
    0xc1, 0xe8, 0x7a, 0x16, 0x26, 0xfb, 0x4c, 0x89, 0xf1, 0x89, 0xea, 0x48, 0x39, 0xf7, 0x73, 0x0b,
    0x48, 0xff, 0xc7, 0x48, 0x83, 0xc3, 0x40, 0x85, 0xd2, 0x7f, 0xc4, 0x48, 0x83, 0xc4, 0x20, 0x5b,
    0x5d, 0x5f, 0x5e, 0x41, 0x5e, 0xc3,
];
/// `Job_CreatePoolN(i, ..)`: pool i at `lea rcx, [rip + ..]` (= [`POOLS`]) plus
/// i * 0x40, then the pool's set-up.
const CREATE_POOL: usize = 0x0582_cab0;
const CREATE_POOL_BYTES: [u8; 21] = [
    0x89, 0xc8, 0x49, 0x89, 0xd0, 0x89, 0xca, 0x48, 0x8d, 0x0d, 0x42, 0x32, 0x99, 0x01, 0x48, 0xc1,
    0xe0, 0x06, 0x48, 0x01, 0xc1,
];
/// The pool's set-up, its first 0x88 bytes: its number at +0x10, its last
/// queue level at +0x18, `(levels + 1) * 0x6008` bytes of queues at +0x8, its
/// worker count at +0x14, `workers * 0x40` bytes of workers at +0.
const POOL_SETUP: usize = 0x01ad_0d60;
const POOL_SETUP_BYTES: [u8; 0x88] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x40, 0xc7,
    0x41, 0x20, 0x01, 0x00, 0x00, 0x00, 0x89, 0x51, 0x10, 0xc7, 0x41, 0x1c, 0x00, 0x00, 0x00, 0x00,
    0x48, 0x89, 0xcf, 0x4c, 0x89, 0xc6, 0x45, 0x8b, 0x20, 0x44, 0x89, 0x61, 0x18, 0x41, 0x8d, 0x44,
    0x24, 0x01, 0x41, 0x8b, 0x58, 0x04, 0x4c, 0x69, 0xf0, 0x08, 0x60, 0x00, 0x00, 0x89, 0x59, 0x14,
    0x4c, 0x89, 0xf1, 0xe8, 0x88, 0x63, 0x4c, 0x03, 0x49, 0x89, 0xc7, 0x41, 0xff, 0xc4, 0x74, 0x20,
    0x4d, 0x85, 0xff, 0x74, 0x1b, 0x4d, 0x89, 0xfc, 0x4c, 0x89, 0xe1, 0xe8, 0xf0, 0x00, 0x00, 0x00,
    0x49, 0x81, 0xc4, 0x08, 0x60, 0x00, 0x00, 0x49, 0x81, 0xc6, 0xf8, 0x9f, 0xff, 0xff, 0x75, 0xe8,
    0x48, 0xc1, 0xe3, 0x06, 0xba, 0x40, 0x00, 0x00, 0x00, 0x4c, 0x89, 0x7f, 0x08, 0x48, 0x89, 0xd9,
    0xe8, 0x7b, 0xb3, 0x2c, 0x03, 0x48, 0x89, 0x07,
];
/// A queue is empty when its push cursor (+0) equals its pop cursor (+4).
const QUEUE_EMPTY: usize = 0x04d9_da50;
const QUEUE_EMPTY_BYTES: [u8; 11] = [
    0x8b, 0x01, 0x8b, 0x49, 0x04, 0x39, 0xc8, 0x0f, 0x94, 0xc0, 0xc3,
];
/// The world's join, `call TaskGraph_WaitAndReset`: the thread whose join
/// returns after it is the main thread.
const WORLD_JOIN_CALL: usize = 0x0067_b774;
const WORLD_JOIN_CALL_BYTES: [u8; 5] = [0xe8, 0xc7, 0xd1, 0xa1, 0x04];

/// The pools (in the image's uninitialised data), 0x40 bytes each.
const POOLS: usize = 0x071b_fd00;
const POOL_STRIDE: usize = 0x40;
/// A worker's bytes, and its busy flag in them.
const WORKER_STRIDE: usize = 0x40;
const WORKER_BUSY: usize = 0x10;
/// A queue level's bytes: two cursors and a ring of 2048 entries.
const QUEUE_STRIDE: usize = 0x6008;
const QUEUE_RING: u32 = 2048;
/// A graph's pending count, and the field Revive (after jaxe) reads as its
/// node count (inside the object: its reset reads up to +0x458).
const GRAPH_PENDING: usize = 0x48;
const GRAPH_NODES: usize = 0xb0;

/// Joins longer than this are counted apart.
const LONG: Duration = Duration::from_millis(12);
const LINE_EVERY: Duration = Duration::from_secs(5);

/// Each place compared before anything is written: what it is, where, its bytes.
const PLACES: [(&str, usize, &[u8]); 6] = [
    ("the join (TaskGraph_WaitAndReset)", JOIN, &JOIN_BYTES),
    ("the wake loop (Job_PoolWakeWorkers)", WAKE, &WAKE_BYTES),
    ("the pool maker", CREATE_POOL, &CREATE_POOL_BYTES),
    ("the pool's set-up", POOL_SETUP, &POOL_SETUP_BYTES),
    ("the queue-empty test", QUEUE_EMPTY, &QUEUE_EMPTY_BYTES),
    (
        "the world join's call",
        WORLD_JOIN_CALL,
        &WORLD_JOIN_CALL_BYTES,
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Mode {
    Off = 0,
    Report = 1,
    Queued = 2,
    All = 3,
}

impl Mode {
    fn from_u8(v: u8) -> Mode {
        match v {
            1 => Mode::Report,
            2 => Mode::Queued,
            3 => Mode::All,
            _ => Mode::Off,
        }
    }

    fn wakes(self) -> bool {
        matches!(self, Mode::Queued | Mode::All)
    }

    fn name(self) -> &'static str {
        match self {
            Mode::Off => "0",
            Mode::Report => "report",
            Mode::Queued => "1",
            Mode::All => "all",
        }
    }
}

/// `VICTORY_JOIN_WAKE` read: unset or empty, `1` from [`AUTO_FROM_THREADS`]
/// logical processors on, else off; anything else not known is an error.
fn parse_mode(raw: Option<&str>, logical: usize) -> Result<Mode, String> {
    match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") => Ok(if logical >= AUTO_FROM_THREADS {
            Mode::Queued
        } else {
            Mode::Off
        }),
        Some("0" | "off") => Ok(Mode::Off),
        Some("report") => Ok(Mode::Report),
        Some("1" | "on") => Ok(Mode::Queued),
        Some("all") => Ok(Mode::All),
        Some(other) => Err(other.to_owned()),
    }
}

/// Whether `VICTORY_AB` (its value) names `VICTORY_JOIN_WAKE` among its switches.
fn named_in_ab(ab: Option<&str>) -> bool {
    ab.is_some_and(|v| {
        v.split(',')
            .skip(1)
            .any(|s| s.trim() == "VICTORY_JOIN_WAKE")
    })
}

/// A pool as read: its workers, how many have their busy flag set, the jobs
/// queued in all its levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pool {
    workers: u32,
    busy: u32,
    queued: u32,
}

impl Pool {
    /// Work queued while a worker sleeps: what the hook is for.
    fn starved(self) -> bool {
        self.queued > 0 && self.busy < self.workers
    }

    /// The count to give the wake loop (busy ones included, as it takes
    /// it), if it is to be called: only when that wakes someone.
    fn wake_ask(self, mode: Mode) -> Option<u32> {
        let ask = match mode {
            Mode::Queued => self.busy.saturating_add(self.queued).min(self.workers),
            Mode::All => self.workers,
            Mode::Off | Mode::Report => return None,
        };
        (ask > self.busy).then_some(ask)
    }
}

/// Pool `index` at `p`, or `None` where it is not made yet or does not look
/// as the title makes it (its own number, 1 to 64 workers, 0 to 15 levels).
/// A level's count is left out if it is not 0 to 2048 (a cursor read while
/// it moves).
///
/// # Safety
/// `p` is readable for 0x20 bytes, and the arrays its pointers name are
/// readable for the sizes the pool's fields give (the title makes them once
/// at start and keeps them).
unsafe fn read_pool(p: usize, index: u32) -> Option<Pool> {
    // SAFETY: the caller's promise.
    unsafe {
        let workers_at = (p as *const usize).read_volatile();
        let queues_at = ((p + 8) as *const usize).read_volatile();
        let own = ((p + 0x10) as *const u32).read_volatile();
        let workers = ((p + 0x14) as *const u32).read_volatile();
        let levels = ((p + 0x18) as *const i32).read_volatile();
        if workers_at == 0
            || queues_at == 0
            || own != index
            || !(1..=64).contains(&workers)
            || !(0..16).contains(&levels)
        {
            return None;
        }
        let busy = (0..workers as usize)
            .map(|k| {
                ((workers_at + k * WORKER_STRIDE + WORKER_BUSY) as *const u32)
                    .read_volatile()
                    .min(1)
            })
            .sum();
        let queued = (0..=levels as usize)
            .map(|l| {
                let q = queues_at + l * QUEUE_STRIDE;
                let (push, pop) = (
                    (q as *const u32).read_volatile(),
                    ((q + 4) as *const u32).read_volatile(),
                );
                push.wrapping_sub(pop)
            })
            .filter(|&d| d <= QUEUE_RING)
            .sum();
        Some(Pool {
            workers,
            busy,
            queued,
        })
    }
}

/// Every place of [`PLACES`] whose bytes differ, or that `read` cannot give.
fn differences<'a>(read: impl Fn(usize, usize) -> Option<&'a [u8]>) -> Vec<String> {
    PLACES
        .iter()
        .filter_map(|&(what, at, want)| match read(at, want.len()) {
            Some(found) if found == want => None,
            Some(found) => Some(format!("{what} at +{at:#x}: {found:02x?}")),
            None => Some(format!("{what} at +{at:#x}: outside the image")),
        })
        .collect()
}

/// The counters, per side (0: not waking, 1: waking).
const JOINS: usize = 0;
const STARVED: usize = 1;
const CALLS: usize = 2;
const ASKED: usize = 3;
const ENDED: usize = 4;
const LONG_ENDED: usize = 5;
const US: usize = 6;
const STARVED_ENDED: usize = 7;
const STARVED_US: usize = 8;
const COUNTERS: usize = 9;

static COUNTS: [[AtomicU64; COUNTERS]; 2] = [const { [const { AtomicU64::new(0) }; COUNTERS] }; 2];

/// The line for one side's counts over `seconds`, `None` if it saw no join.
fn line(side: usize, d: &[u64; COUNTERS], seconds: f64) -> Option<String> {
    if d[JOINS] == 0 && d[ENDED] == 0 {
        return None;
    }
    let ms = |us: u64| us as f64 / 1000.0;
    let mean = |us: u64, n: u64| if n > 0 { ms(us) / n as f64 } else { 0.0 };
    Some(format!(
        "{}: joins={} queued_while_asleep={} ended={} held_ms={:.1} ({:.1} % of {seconds:.0} s) mean_ms={:.3} \
         over_12ms={} | queued_while_asleep: ended={} held_ms={:.1} mean_ms={:.3} | wake_calls={} workers_asked={}",
        if side == 1 { "waking" } else { "not waking" },
        d[JOINS],
        d[STARVED],
        d[ENDED],
        ms(d[US]),
        ms(d[US]) / (seconds * 10.0),
        mean(d[US], d[ENDED]),
        d[LONG_ENDED],
        d[STARVED_ENDED],
        ms(d[STARVED_US]),
        mean(d[STARVED_US], d[STARVED_ENDED]),
        d[CALLS],
        d[ASKED],
    ))
}

#[cfg(windows)]
mod hooks {
    use std::cell::Cell;
    use std::sync::OnceLock;
    use std::sync::atomic::Ordering::Relaxed;
    use std::sync::atomic::{AtomicU8, AtomicU32, AtomicUsize};
    use std::time::Instant;

    use victory_loader::callhook::{self, Regs};

    use super::*;

    /// The mode asked for, and the waking mode of a `VICTORY_AB` phase with the switch on.
    static MODE: AtomicU8 = AtomicU8::new(0);
    static AB_WAKING: AtomicU8 = AtomicU8::new(Mode::Queued as u8);
    static BASE: AtomicUsize = AtomicUsize::new(0);
    static MAIN_TID: AtomicU32 = AtomicU32::new(0);
    static START: OnceLock<Instant> = OnceLock::new();

    /// The join this thread is in.
    #[derive(Clone, Copy)]
    struct Open {
        graph: u64,
        at_us: u64,
        starved: bool,
        waking: bool,
    }

    thread_local! {
        static OPEN: Cell<Option<Open>> = const { Cell::new(None) };
    }

    fn now_us() -> u64 {
        START.get_or_init(Instant::now).elapsed().as_micros() as u64
    }

    /// The mode now: `VICTORY_AB`'s phase if it names the switch, else the one asked for.
    fn mode_now() -> Mode {
        match victory_gpu::ab_pick("VICTORY_JOIN_WAKE") {
            Some(true) => Mode::from_u8(AB_WAKING.load(Relaxed)),
            Some(false) => Mode::Report,
            None => Mode::from_u8(MODE.load(Relaxed)),
        }
    }

    /// At the join's entry: on the main thread, with the graph not done.
    unsafe extern "C" fn entered(regs: *mut Regs) {
        // SAFETY: the thunk's saved registers.
        let (graph, ret) = unsafe { ((*regs).rcx, (*regs).ret) };
        if graph == 0 {
            return;
        }
        let base = BASE.load(Relaxed);
        // SAFETY: a plain query.
        let tid = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        let main = MAIN_TID.load(Relaxed);
        if main == 0 {
            if ret.wrapping_sub(base as u64)
                != (WORLD_JOIN_CALL + WORLD_JOIN_CALL_BYTES.len()) as u64
            {
                return;
            }
            MAIN_TID.store(tid, Relaxed);
        } else if main != tid {
            return;
        }
        // A join left open (the graph read done here, so not counted, but
        // the title then waited) is not ended by this one's end.
        let _ = OPEN.try_with(|o| o.set(None));
        let mode = mode_now();
        if mode == Mode::Off {
            return;
        }
        // SAFETY: the graph the title reads +0x48 of next; +0xb0 is in the
        // same object (its reset reads up to +0x458).
        let (pending, nodes) = unsafe {
            (
                ((graph as usize + GRAPH_PENDING) as *const u32).read_volatile(),
                ((graph as usize + GRAPH_NODES) as *const u32).read_volatile(),
            )
        };
        if pending == 0 || nodes == 0 {
            return;
        }
        let waking = mode.wakes();
        let side = &COUNTS[usize::from(waking)];
        side[JOINS].fetch_add(1, Relaxed);
        let mut starved = false;
        for i in 0..2u32 {
            let pool = base + POOLS + i as usize * POOL_STRIDE;
            // SAFETY: the pools are in the image's data (their maker's bytes
            // compared at install); the arrays they name are made once at
            // start and kept.
            let Some(p) = (unsafe { read_pool(pool, i) }) else {
                continue;
            };
            starved |= p.starved();
            if let Some(ask) = p.wake_ask(mode) {
                side[CALLS].fetch_add(1, Relaxed);
                side[ASKED].fetch_add(u64::from(ask - p.busy), Relaxed);
                type Wake = unsafe extern "C" fn(u64, u32);
                // SAFETY: the wake loop compared whole at install; the pool
                // was just read as the title makes it.
                unsafe {
                    let wake: Wake = std::mem::transmute::<usize, Wake>(base + WAKE);
                    wake(pool as u64, ask);
                }
            }
        }
        if starved {
            side[STARVED].fetch_add(1, Relaxed);
        }
        let open = Open {
            graph,
            at_us: now_us(),
            starved,
            waking,
        };
        let _ = OPEN.try_with(|o| o.set(Some(open)));
    }

    /// At the join's end (`mov dword [rcx+0x48], 0`), on any thread.
    unsafe extern "C" fn ended(regs: *mut Regs) {
        // SAFETY: the thunk's saved registers.
        let graph = unsafe { (*regs).rcx };
        let Ok(Some(open)) = OPEN.try_with(Cell::get) else {
            return;
        };
        if open.graph != graph {
            return;
        }
        let _ = OPEN.try_with(|o| o.set(None));
        let us = now_us().saturating_sub(open.at_us);
        let side = &COUNTS[usize::from(open.waking)];
        side[ENDED].fetch_add(1, Relaxed);
        side[US].fetch_add(us, Relaxed);
        if us >= LONG.as_micros() as u64 {
            side[LONG_ENDED].fetch_add(1, Relaxed);
        }
        if open.starved {
            side[STARVED_ENDED].fetch_add(1, Relaxed);
            side[STARVED_US].fetch_add(us, Relaxed);
        }
    }

    /// Every 5 s, a line per side seen.
    fn lines(label: String) {
        let mut before = [[0u64; COUNTERS]; 2];
        let mut at = Instant::now();
        loop {
            std::thread::sleep(LINE_EVERY);
            let seconds = at.elapsed().as_secs_f64();
            at = Instant::now();
            let mut parts = Vec::new();
            for (side, was) in before.iter_mut().enumerate() {
                let now: [u64; COUNTERS] = std::array::from_fn(|k| COUNTS[side][k].load(Relaxed));
                let d: [u64; COUNTERS] = std::array::from_fn(|k| now[k].wrapping_sub(was[k]));
                *was = now;
                parts.extend(line(side, &d, seconds));
            }
            if parts.is_empty() {
                parts.push("no main-thread join with the graph not done".into());
            }
            tracing::info!(
                "join wake ({label}), the last {seconds:.1} s: {}",
                parts.join("; ")
            );
        }
    }

    /// Places the join's hooks for `VICTORY_JOIN_WAKE` (see the module).
    ///
    /// # Safety
    /// The image of `size` bytes at `base` stays mapped and no thread runs its
    /// code yet.
    pub unsafe fn install_asked(base: usize, size: usize, retail: bool) {
        let logical = std::thread::available_parallelism().map_or(1, |n| n.get());
        let raw = std::env::var("VICTORY_JOIN_WAKE").ok();
        let in_ab = cfg!(feature = "diagnostics")
            && named_in_ab(std::env::var("VICTORY_AB").ok().as_deref());
        let mode = match parse_mode(raw.as_deref(), logical) {
            Ok(m) => m,
            Err(other) => {
                tracing::warn!(
                    "join wake (VICTORY_JOIN_WAKE={other}): not 0, report, 1 or all; nothing placed"
                );
                return;
            }
        };
        if mode == Mode::Off && !in_ab {
            return;
        }
        let refused = |why: String| {
            tracing::warn!(
                "join wake (VICTORY_JOIN_WAKE): {why}; nothing placed, the title as it is"
            )
        };
        if !retail {
            return refused("not the build these places are for".into());
        }
        let bad = differences(|at, len| {
            // SAFETY: inside the mapped image of `size` bytes.
            (at + len <= size)
                .then(|| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) })
        });
        if !bad.is_empty() {
            return refused(format!("the image differs: {}", bad.join("; ")));
        }
        MODE.store(mode as u8, Relaxed);
        AB_WAKING.store(
            (if mode == Mode::All {
                Mode::All
            } else {
                Mode::Queued
            }) as u8,
            Relaxed,
        );
        BASE.store(base, Relaxed);
        let _ = START.get_or_init(Instant::now);
        // SAFETY: the caller's promise; `hook_entry` compares the prologue again.
        if let Err(e) =
            unsafe { callhook::hook_entry(base + JOIN, &JOIN_BYTES[..JOIN_PROLOGUE], entered) }
        {
            return refused(format!("the join's entry not hooked ({e})"));
        }
        let end = &JOIN_BYTES[JOIN_END..JOIN_END + JOIN_END_LEN];
        // SAFETY: as above; the join's end is reached by a jump to its first
        // byte and by falling through, never into it (the function was
        // compared whole).
        let lengths = match unsafe { callhook::hook_inside(base + JOIN + JOIN_END, end, ended) } {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(
                    "join wake: the join's end not hooked ({e}); the joins' lengths not counted"
                );
                false
            }
        };
        let label = if in_ab {
            format!(
                "VICTORY_AB: report when off, {} when on",
                Mode::from_u8(AB_WAKING.load(Relaxed)).name()
            )
        } else {
            format!("VICTORY_JOIN_WAKE={}", mode.name())
        };
        tracing::info!(
            logical,
            lengths,
            "join wake ({label}): placed at the title's task-graph join (+{JOIN:#x}) and its end (+{:#x}); \
             pools 0 and 1 {} at the main thread's joins; a line every 5 s; VICTORY_JOIN_WAKE=0 leaves the title as it is",
            JOIN + JOIN_END,
            if mode.wakes() || in_ab {
                "woken"
            } else {
                "read, nothing woken,"
            },
        );
        let _ = std::thread::Builder::new()
            .name("victory-join-wake".into())
            .spawn(move || lines(label));
    }
}

#[cfg(windows)]
pub use hooks::install_asked;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_wakes_from_12_logical_processors_and_the_variable_wins() {
        assert_eq!(parse_mode(None, 8), Ok(Mode::Off));
        assert_eq!(parse_mode(None, AUTO_FROM_THREADS - 1), Ok(Mode::Off));
        assert_eq!(parse_mode(None, AUTO_FROM_THREADS), Ok(Mode::Queued));
        assert_eq!(parse_mode(Some(""), 24), Ok(Mode::Queued));
        assert_eq!(parse_mode(None, 24), Ok(Mode::Queued));
        assert_eq!(parse_mode(Some("0"), 24), Ok(Mode::Off));
        assert_eq!(parse_mode(Some(" off "), 24), Ok(Mode::Off));
        assert_eq!(parse_mode(Some("report"), 24), Ok(Mode::Report));
        assert_eq!(parse_mode(Some("REPORT"), 4), Ok(Mode::Report));
        assert_eq!(parse_mode(Some("1"), 4), Ok(Mode::Queued));
        assert_eq!(parse_mode(Some("on"), 4), Ok(Mode::Queued));
        assert_eq!(parse_mode(Some("all"), 4), Ok(Mode::All));
        assert_eq!(parse_mode(Some("2"), 24), Err("2".into()));
        for m in [Mode::Off, Mode::Report, Mode::Queued, Mode::All] {
            assert_eq!(Mode::from_u8(m as u8), m);
            assert_eq!(parse_mode(Some(m.name()), 24), Ok(m));
        }
    }

    #[test]
    fn the_switch_is_found_among_ab_switches_only() {
        assert!(named_in_ab(Some("10,VICTORY_JOIN_WAKE")));
        assert!(named_in_ab(Some(
            "10,VICTORY_PHASE_ORDER, VICTORY_JOIN_WAKE"
        )));
        assert!(!named_in_ab(Some("VICTORY_JOIN_WAKE")));
        assert!(!named_in_ab(Some("10,VICTORY_JOIN_WAKE_X")));
        assert!(!named_in_ab(None));
    }

    #[test]
    fn the_wake_loop_is_asked_for_the_busy_and_the_queued_up_to_the_workers() {
        let p = |workers, busy, queued| Pool {
            workers,
            busy,
            queued,
        };
        // Two queued, three busy of eight: five asked, the loop wakes two.
        assert_eq!(p(8, 3, 2).wake_ask(Mode::Queued), Some(5));
        // More queued than sleeping: every worker asked for.
        assert_eq!(p(8, 6, 40).wake_ask(Mode::Queued), Some(8));
        // Nothing queued, or nobody asleep: no call.
        assert_eq!(p(8, 3, 0).wake_ask(Mode::Queued), None);
        assert_eq!(p(8, 8, 5).wake_ask(Mode::Queued), None);
        // `all`: every worker, if one sleeps.
        assert_eq!(p(8, 3, 0).wake_ask(Mode::All), Some(8));
        assert_eq!(p(8, 8, 0).wake_ask(Mode::All), None);
        // Counting or off: never.
        assert_eq!(p(8, 0, 9).wake_ask(Mode::Report), None);
        assert_eq!(p(8, 0, 9).wake_ask(Mode::Off), None);
        assert!(p(8, 7, 1).starved());
        assert!(!p(8, 8, 1).starved());
        assert!(!p(8, 0, 0).starved());
        assert_eq!(p(64, u32::MAX, u32::MAX).wake_ask(Mode::Queued), None);
    }

    /// A pool laid out as the title's set-up makes it, in our memory.
    struct Made {
        pool: [u64; 8],
        _workers: Vec<[u32; 16]>,
        _queues: Vec<u8>,
    }

    fn made(index: u32, busy: &[u32], cursors: &[(u32, u32)]) -> Made {
        let mut workers = vec![[0u32; 16]; busy.len()];
        for (w, &b) in workers.iter_mut().zip(busy) {
            w[WORKER_BUSY / 4] = b;
        }
        let mut queues = vec![0u8; cursors.len() * QUEUE_STRIDE];
        for (l, &(push, pop)) in cursors.iter().enumerate() {
            queues[l * QUEUE_STRIDE..][..4].copy_from_slice(&push.to_le_bytes());
            queues[l * QUEUE_STRIDE + 4..][..4].copy_from_slice(&pop.to_le_bytes());
        }
        let mut pool = [0u64; 8];
        pool[0] = workers.as_ptr() as u64;
        pool[1] = queues.as_ptr() as u64;
        pool[2] = u64::from(index) | (u64::from(busy.len() as u32) << 32);
        pool[3] = u64::from((cursors.len() - 1) as u32);
        Made {
            pool,
            _workers: workers,
            _queues: queues,
        }
    }

    #[test]
    fn a_pool_is_read_as_the_title_lays_it_out() {
        let m = made(
            1,
            &[1, 0, 0, 1, 0, 0],
            &[(10, 7), (0, 0), (u32::MAX, u32::MAX - 2)],
        );
        // SAFETY: our pool and its arrays, alive in `m`.
        let read = unsafe { read_pool(m.pool.as_ptr() as usize, 1) };
        assert_eq!(
            read,
            Some(Pool {
                workers: 6,
                busy: 2,
                queued: 5
            })
        );
        // A cursor read while it moves (more than the ring) is left out.
        let m = made(0, &[0, 0], &[(5000, 1), (3, 1)]);
        // SAFETY: as above.
        assert_eq!(
            unsafe { read_pool(m.pool.as_ptr() as usize, 0) },
            Some(Pool {
                workers: 2,
                busy: 0,
                queued: 2
            })
        );
        // Another pool's number, or a pool not made yet: nothing.
        // SAFETY: as above.
        assert_eq!(unsafe { read_pool(m.pool.as_ptr() as usize, 1) }, None);
        let empty = [0u64; 8];
        // SAFETY: our zeroed pool.
        assert_eq!(unsafe { read_pool(empty.as_ptr() as usize, 0) }, None);
    }

    /// `rel32` target of the instruction ending at `end` whose last four bytes are `rel`.
    fn target(end: usize, rel: &[u8]) -> usize {
        (end as i64 + i64::from(i32::from_le_bytes(rel.try_into().unwrap()))) as usize
    }

    #[test]
    fn the_places_agree_with_each_other() {
        // The world join's call goes to the join.
        assert_eq!(
            target(WORLD_JOIN_CALL + 5, &WORLD_JOIN_CALL_BYTES[1..]),
            JOIN
        );
        // The pool maker's `lea` names the pools.
        assert_eq!(target(CREATE_POOL + 14, &CREATE_POOL_BYTES[10..14]), POOLS);
        // The hooked prologue and end; the `je` after the `lock xadd` and the
        // jump after the end.
        assert_eq!(
            &JOIN_BYTES[..JOIN_PROLOGUE],
            &[0x56, 0x48, 0x83, 0xec, 0x20]
        );
        assert_eq!(
            &JOIN_BYTES[JOIN_END..JOIN_END + JOIN_END_LEN],
            &[0xc7, 0x41, 0x48, 0, 0, 0, 0]
        );
        assert_eq!(JOIN_BYTES[0x3c], 0x74);
        assert_eq!(0x3e + JOIN_BYTES[0x3d] as usize, JOIN_END);
        assert_eq!(&JOIN_BYTES[JOIN_END + JOIN_END_LEN..][..2], &[0xeb, 0xb3]);
        // The pending count is what the join tests and the `lock xadd` adds to.
        assert_eq!(&JOIN_BYTES[5..8], &[0x8b, 0x41, GRAPH_PENDING as u8]);
        assert_eq!(
            &JOIN_BYTES[0x35..0x3a],
            &[0xf0, 0x0f, 0xc1, 0x41, GRAPH_PENDING as u8]
        );
        // The wake loop's busy flag and stride.
        assert_eq!(
            &WAKE_BYTES[0x30..0x39],
            &[
                0x46,
                0x8b,
                0x54,
                0x08,
                WORKER_BUSY as u8,
                0x49,
                0x83,
                0xc1,
                WORKER_STRIDE as u8
            ]
        );
        // The set-up's queue level size.
        assert_eq!(
            u32::from_le_bytes(POOL_SETUP_BYTES[0x39..0x3d].try_into().unwrap()) as usize,
            QUEUE_STRIDE
        );
    }

    #[test]
    fn every_place_is_compared_and_a_difference_named() {
        let image = |at: usize, len: usize| {
            PLACES
                .iter()
                .find(|p| p.1 == at && p.2.len() == len)
                .map(|p| p.2)
        };
        assert!(differences(image).is_empty());
        let mut wake = WAKE_BYTES;
        wake[0x75] ^= 1;
        let changed = |at: usize, len: usize| {
            if at == WAKE {
                Some(&wake[..])
            } else {
                image(at, len)
            }
        };
        let bad = differences(changed);
        assert_eq!(bad.len(), 1);
        assert!(bad[0].starts_with("the wake loop"), "{bad:?}");
        assert_eq!(differences(|_, _| None).len(), PLACES.len());
    }

    #[test]
    fn a_line_per_side_seen() {
        let mut d = [0u64; COUNTERS];
        assert_eq!(line(0, &d, 5.0), None);
        d[JOINS] = 800;
        d[STARVED] = 600;
        d[ENDED] = 800;
        d[US] = 2_000_000;
        d[LONG_ENDED] = 3;
        d[STARVED_ENDED] = 600;
        d[STARVED_US] = 1_800_000;
        let text = line(0, &d, 5.0).unwrap();
        assert!(text.starts_with("not waking: joins=800 queued_while_asleep=600 ended=800 held_ms=2000.0 (40.0 % of 5 s)"), "{text}");
        assert!(text.contains("mean_ms=2.500 over_12ms=3"), "{text}");
        assert!(
            text.contains("queued_while_asleep: ended=600 held_ms=1800.0 mean_ms=3.000"),
            "{text}"
        );
        d[CALLS] = 900;
        d[ASKED] = 1200;
        let text = line(1, &d, 5.0).unwrap();
        assert!(
            text.starts_with("waking: ") && text.ends_with("wake_calls=900 workers_asked=1200"),
            "{text}"
        );
    }
}
