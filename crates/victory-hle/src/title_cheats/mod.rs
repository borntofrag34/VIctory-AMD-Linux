//! Story-mode cheats made by the game's own functions, asked for with key
//! chords (`VICTORY_CHEATS=1`; off by default: without it nothing of the
//! game is hooked or read and the keys are the game's alone).
//!
//! Ported from ReTerryDavis/ReVIctory (GPL-3.0-or-later),
//! `crates/victory-hle/src/title_cheats.rs`: b596997 (the cheats by the game's
//! functions on its task queue 4), 8ba20c6 (the call-in on the threads with
//! the game's queues), 8f99bd9 (the code compared as the loader's TLS pass
//! leaves it), 5397318 (the clock), c23f2fc (god mode), ca1a3a6 (infinite
//! ammo), c56d0b9 (the waypoint teleport's wait for the ground) and main.
//! ReVIctory asks for them from a Cheats tab of its overlay, which we do not
//! have: here a keyboard thread asks ([`keys`]), and every request and what
//! the game did is a log line.
//!
//! How a cheat gets onto the game's update: the game's task-queue function
//! (+0x2e5b80) calls [`queue_point`] first (`victory_loader::queue_hook`,
//! installed with the switch only). Whoever calls it is one of the game's
//! threads, and when that thread has its task queues (its TLS block's
//! +0x1400) a waiting cheat is handed to queue 4 as the game's own cheats
//! are (a closure of ours whose 4-byte capture is a ticket), and the game
//! runs it on its update. The toggles (invincibility, infinite ammo, never
//! wanted) are kept on the same way, a tick every 120 ms while one is on.
//!
//! Every game function used is compared at load (`sites`); a cheat whose
//! code differs is not offered (its key says so in the log).
//!
//! The free camera and the field of view ([`freecam`]; ReVIctory ca1a3a6,
//! 0b64e1e, 985d218) also have the game's camera-frame function call ours
//! first (`victory_loader::camera_hook`), installed with the switch only and
//! only when the code they need is the expected one.

mod freecam;
mod keys;
mod make;
mod sites;

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use freecam::FovStep;
use sites::{COPY_U32, NOTHING, PHASE, PHASE_FALLBACK, RUN_IN_PHASE};

/// A cheat the keys can ask for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cheat {
    /// The player cannot be hurt; health topped up.
    Invincible(bool),
    /// The player's vehicle (and the next) cannot be damaged.
    VehicleInvincible(bool),
    /// Bottomless clip and infinite ammunition.
    InfiniteAmmo(bool),
    /// No wanted level: the most stars 0, cleared at once.
    NeverWanted(bool),
    /// The wanted level to 0 now.
    ClearWanted,
    /// The player (or the vehicle) to the map's waypoint.
    TeleportWaypoint,
    /// The clock an hour on (the game's clock skip), or back.
    HourForward,
    HourBack,
    /// The clock stopped, or running again.
    FreezeClock(bool),
    /// The next of the game's weather types, at once and locked there.
    NextWeather,
    /// The weather the game's own again (no type forced or locked).
    DynamicWeather,
    /// The player's health back to full.
    Heal,
    /// The player's vehicle repaired.
    RepairVehicle,
    /// The camera let go of the player and flown with the keys and the
    /// mouse (the player held still meanwhile), or given back.
    FreeCam(bool),
    /// The player (or the vehicle) to where the free camera is.
    TeleportToFreeCam,
    /// The vertical field of view a step wider or narrower, or the game's.
    FieldOfView(FovStep),
}

impl Cheat {
    /// One of each kind (the toggles' values do not matter).
    const ALL: [Cheat; 16] = [
        Cheat::Invincible(true),
        Cheat::VehicleInvincible(true),
        Cheat::InfiniteAmmo(true),
        Cheat::NeverWanted(true),
        Cheat::ClearWanted,
        Cheat::TeleportWaypoint,
        Cheat::HourForward,
        Cheat::HourBack,
        Cheat::FreezeClock(true),
        Cheat::NextWeather,
        Cheat::DynamicWeather,
        Cheat::Heal,
        Cheat::RepairVehicle,
        Cheat::FreeCam(true),
        Cheat::TeleportToFreeCam,
        Cheat::FieldOfView(FovStep::Game),
    ];

    fn label(self) -> &'static str {
        match self {
            Cheat::Invincible(_) => "invincibility",
            Cheat::VehicleInvincible(_) => "vehicle invincibility",
            Cheat::InfiniteAmmo(_) => "infinite ammo",
            Cheat::NeverWanted(_) => "never wanted",
            Cheat::ClearWanted => "clear wanted level",
            Cheat::TeleportWaypoint => "teleport to the waypoint",
            Cheat::HourForward => "clock +1 hour",
            Cheat::HourBack => "clock -1 hour",
            Cheat::FreezeClock(_) => "stop or start the clock",
            Cheat::NextWeather => "next weather (locked)",
            Cheat::DynamicWeather => "dynamic weather again",
            Cheat::Heal => "heal",
            Cheat::RepairVehicle => "repair vehicle",
            Cheat::FreeCam(_) => "free camera",
            Cheat::TeleportToFreeCam => "teleport to the free camera",
            Cheat::FieldOfView(FovStep::Wider) => "field of view wider",
            Cheat::FieldOfView(FovStep::Narrower) => "field of view narrower",
            Cheat::FieldOfView(FovStep::Game) => "the game's field of view",
        }
    }

    /// The toggle's new value, if it is one.
    fn turned(self) -> Option<bool> {
        match self {
            Cheat::Invincible(on)
            | Cheat::VehicleInvincible(on)
            | Cheat::InfiniteAmmo(on)
            | Cheat::NeverWanted(on)
            | Cheat::FreezeClock(on)
            | Cheat::FreeCam(on) => Some(on),
            _ => None,
        }
    }
}

/// The game's image, once the cheats are installed (0 before).
static BASE: AtomicUsize = AtomicUsize::new(0);
/// What `sites::verify` found at load: each cheat, allowed or why not.
static ALLOWED: OnceLock<Vec<(Cheat, Result<(), String>)>> = OnceLock::new();

/// Whether `VICTORY_CHEATS=1` asks for the cheats.
pub fn asked() -> bool {
    std::env::var_os("VICTORY_CHEATS").is_some_and(|v| v == "1")
}

/// Whether the cheats are installed and running.
fn running() -> bool {
    BASE.load(Relaxed) != 0
}

/// Whether the game is shown no keys now (`modules::gameinput`): the
/// cheats' chord is held, or the free camera flies.
pub(crate) fn keys_withheld() -> bool {
    keys::chord_held() || freecam::flying()
}

/// Whether the game is shown its pads at rest now: the free camera flies.
pub(crate) fn pads_withheld() -> bool {
    freecam::flying()
}

/// Each cheat refused, and why, as one line.
fn refusals(allowed: &[(Cheat, Result<(), String>)]) -> String {
    allowed
        .iter()
        .filter_map(|(cheat, ok)| {
            ok.as_ref()
                .err()
                .map(|why| format!("{}: {why}", cheat.label()))
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Compares the game's functions the cheats use, hooks the task-queue
/// function and starts the keys, when `VICTORY_CHEATS=1` asks for it and
/// the image is the retail build (1.0.2.1) the offsets belong to; says what
/// it did either way. Without the switch it does nothing at all.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn install(base: usize, size: usize, retail: bool) {
    if !asked() {
        return;
    }
    if !retail {
        tracing::warn!(
            "title cheats: not installed, the game is not the build 1.0.2.1 their offsets belong to"
        );
        return;
    }
    // SAFETY: as the caller says (reads of the image, before the hooks).
    let mut allowed = unsafe { sites::verify(base, size) };
    if allowed.iter().all(|(_, ok)| ok.is_err()) {
        tracing::warn!(why = %refusals(&allowed), "title cheats: none can be made, not installed");
        return;
    }
    let hook = queue_point as *const () as usize;
    // SAFETY: as the caller says; the hook is a function of ours that lives
    // as long as the process and catches its panics.
    if let Err(why) = unsafe { victory_loader::queue_hook::install(base, size, hook) } {
        tracing::warn!(
            why,
            "title cheats: not installed, the game's task queue cannot call ours"
        );
        return;
    }
    let camera = allowed
        .iter()
        .any(|(cheat, ok)| ok.is_ok() && freecam::uses_camera(*cheat));
    // SAFETY: as the caller says.
    if camera && let Err(why) = unsafe { freecam::install(base, size) } {
        for (cheat, ok) in &mut allowed {
            if freecam::uses_camera(*cheat) && ok.is_ok() {
                *ok = Err(format!("the camera hook is not installed ({why})"));
            }
        }
    }
    for cheat in keys::at_start() {
        let ok = allowed
            .iter()
            .any(|(c, a)| same_kind(*c, cheat) && a.is_ok());
        if ok && make::on_at_start(cheat) {
            tracing::info!(
                cheat = cheat.label(),
                "title cheats: on from the start (VICTORY_CHEATS_ON)"
            );
        } else {
            tracing::warn!(
                cheat = cheat.label(),
                "title cheats: cannot be on from the start"
            );
        }
    }
    let refused = refusals(&allowed);
    let _ = ALLOWED.set(allowed);
    BASE.store(base, Relaxed);
    keys::start();
    if refused.is_empty() {
        tracing::info!("title cheats: all the game's functions they use are the expected ones");
    } else {
        tracing::warn!(not_offered = %refused, "title cheats: some are not offered");
    }
    tracing::info!(keys = %keys::describe(), "title cheats: ready (hold Ctrl+Alt, press a digit of the top row, or minus or equals)");
}

fn same_kind(a: Cheat, b: Cheat) -> bool {
    std::mem::discriminant(&a) == std::mem::discriminant(&b)
}

/// The cheats asked for and not yet handed to the game.
static ASKED: Mutex<VecDeque<Cheat>> = Mutex::new(VecDeque::new());
/// Whether [`ASKED`] may hold one (read on every call of the game's task
/// queue function).
static WAITING: AtomicBool = AtomicBool::new(false);

/// A key asks for `cheat` (a toggle is turned the other way from where it
/// is); the next of the game's threads with task queues hands it on.
fn ask(cheat: Cheat, key: &str) {
    if !running() {
        return;
    }
    let cheat = make::toggled(cheat);
    let allowed = ALLOWED
        .get()
        .and_then(|all| all.iter().find(|(c, _)| same_kind(*c, cheat)));
    if let Some((_, Err(why))) = allowed {
        tracing::info!(key, cheat = cheat.label(), why = %why, "title cheats: not offered");
        return;
    }
    tracing::info!(key, cheat = cheat.label(), on = ?cheat.turned(), "title cheats: asked");
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    if asked.len() < 16 {
        asked.push_back(cheat);
    }
    WAITING.store(true, Relaxed);
}

/// Milliseconds since the first look (a clock for the tick).
fn millis_since_start() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
        + 1
}

/// How often the toggles are kept on.
const TICK_EVERY_MS: u64 = 120;
static TICK_LAST: AtomicU64 = AtomicU64::new(0);
/// The ticket of the tick (a cheat's ticket is never it).
const TICK: u32 = 0xffff_fffe;

/// Whether the tick is due; one thread takes it.
fn take_tick() -> bool {
    let last = TICK_LAST.load(Relaxed);
    let now = millis_since_start();
    now.saturating_sub(last) >= TICK_EVERY_MS
        && TICK_LAST
            .compare_exchange(last, now, Relaxed, Relaxed)
            .is_ok()
}

/// The game's task-queue function calls this first, on whichever of its
/// threads calls it (`victory_loader::queue_hook`). Costs a few atomic
/// loads unless a cheat waits or a toggle is on. Must not unwind.
extern "system" fn queue_point(_phase: i32, _closure: usize) {
    if !WAITING.load(Relaxed) && !make::ticking() {
        return;
    }
    thread_local! {
        static INSIDE: Cell<bool> = const { Cell::new(false) };
    }
    // Handing a cheat to the game calls the queue function again.
    if INSIDE.with(|inside| inside.replace(true)) {
        return;
    }
    let _ = std::panic::catch_unwind(point);
    INSIDE.with(|inside| inside.set(false));
}

/// On a thread of the game's with task queues: the waiting cheats, and the
/// tick when due, handed to queue 4.
fn point() {
    let base = BASE.load(Relaxed);
    if base == 0 || !thread_has_queues(base) {
        return;
    }
    if WAITING.swap(false, Relaxed) {
        loop {
            let next = ASKED.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            let Some(cheat) = next else { break };
            tracing::info!(
                cheat = cheat.label(),
                thread = thread_id(),
                "title cheats: handed to the game's task queue 4"
            );
            hand_to_game(base, stash(cheat));
        }
    }
    if make::ticking() && take_tick() {
        hand_to_game(base, TICK);
    }
}

fn thread_id() -> u32 {
    // SAFETY: a plain query.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

/// `n` (at most 8) bytes of our own process at `address`, if they can be
/// read: the game's objects are read this way, a freed one gives `None`.
fn peek(address: usize, n: usize) -> Option<u64> {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    if n > 8 || address == 0 {
        return None;
    }
    let mut value = [0u8; 8];
    // SAFETY: the kernel copies at most eight bytes into `value`, and fails
    // where there is nothing to read.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const _,
            value.as_mut_ptr().cast(),
            n,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then(|| u64::from_le_bytes(value))
}

/// Whether this thread has the game's task queues: its block of the
/// image's static TLS (`TLS array[index]`, the loader's index) is set up
/// and has a queue for [`PHASE`] (or for the phase that stands in for it).
fn thread_has_queues(base: usize) -> bool {
    let tls: usize;
    // SAFETY: reads the TEB's TLS array pointer (gs:[0x58] on x64 Windows).
    unsafe {
        std::arch::asm!("mov {}, qword ptr gs:[0x58]", out(reg) tls, options(nostack, readonly, preserves_flags));
    }
    let index = victory_loader::image_tls_index() as usize;
    let ready = || -> Option<bool> {
        let block = peek(tls + index * 8, 8)? as usize;
        let initialised = peek(block + 8, 1)? != 0;
        let queues = peek(block + 0x1400, 8)? as usize;
        let mut queue = peek(queues + PHASE as usize * 8, 8)?;
        if queue == 0 {
            let other = peek(base + PHASE_FALLBACK + PHASE as usize * 4, 4)? as u32 as i32;
            if (0..32).contains(&other) {
                queue = peek(queues + other as usize * 8, 8)?;
            }
        }
        Some(initialised && queues != 0 && queue != 0)
    };
    tls != 0 && ready().unwrap_or(false)
}

/// The cheats handed to the game and not yet run, by ticket (the closure's
/// capture is the 4-byte ticket, as the game's copy function takes).
static STASH: Mutex<VecDeque<(u32, Cheat)>> = Mutex::new(VecDeque::new());
static NEXT_TICKET: AtomicU32 = AtomicU32::new(1);

fn stash(cheat: Cheat) -> u32 {
    let mut ticket = NEXT_TICKET.fetch_add(1, Relaxed);
    if ticket == 0 || ticket == TICK {
        ticket = NEXT_TICKET.fetch_add(2, Relaxed);
    }
    let mut stash = STASH.lock().unwrap_or_else(|e| e.into_inner());
    if stash.len() >= 64 {
        stash.pop_front();
    }
    stash.push_back((ticket, cheat));
    ticket
}

fn take_stashed(ticket: u32) -> Option<Cheat> {
    let mut stash = STASH.lock().unwrap_or_else(|e| e.into_inner());
    let at = stash.iter().position(|(t, _)| *t == ticket)?;
    stash.remove(at).map(|(_, cheat)| cheat)
}

/// A closure as the game's task queue takes it: its capture, the function
/// it runs with the capture, the capture's copy and its end.
#[repr(C)]
#[allow(dead_code)] // read by the game's task queue
struct Closure {
    data: *const u8,
    invoke: usize,
    manage: usize,
    finish: usize,
}

/// `ticket` handed to the game's task queue 4 (run at once when this
/// thread is in that phase).
fn hand_to_game(base: usize, ticket: u32) {
    let closure = Closure {
        data: (&ticket as *const u32).cast(),
        invoke: run as *const () as usize,
        manage: base + COPY_U32,
        finish: base + NOTHING,
    };
    type RunInPhase = unsafe extern "system" fn(i32, *const Closure);
    // SAFETY: compared at load; it copies the 4-byte capture before it
    // returns.
    unsafe {
        let run_in_phase = std::mem::transmute::<usize, RunInPhase>(base + RUN_IN_PHASE);
        run_in_phase(PHASE, &closure);
    }
}

/// What the game's task queue runs: the cheat of the ticket, or the tick.
extern "system" fn run(ticket: *const u32) {
    // SAFETY: the capture the queue copied from ours.
    let ticket = unsafe { ticket.read() };
    let base = BASE.load(Relaxed);
    if ticket == TICK {
        let _ = std::panic::catch_unwind(|| make::tick(base));
        return;
    }
    let Some(cheat) = take_stashed(ticket) else {
        return;
    };
    let done = std::panic::catch_unwind(|| make::apply(base, cheat))
        .unwrap_or_else(|_| Err("a panic in our code".to_owned()));
    match done {
        Ok(what) => {
            tracing::info!(cheat = cheat.label(), what = %what, "title cheats: made by the game")
        }
        Err(why) => tracing::info!(cheat = cheat.label(), why = %why, "title cheats: not made"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kinds_are_told_apart_whatever_a_toggles_value() {
        assert!(same_kind(Cheat::Invincible(true), Cheat::Invincible(false)));
        assert!(!same_kind(
            Cheat::Invincible(true),
            Cheat::VehicleInvincible(true)
        ));
        for (i, a) in Cheat::ALL.iter().enumerate() {
            for b in &Cheat::ALL[i + 1..] {
                assert!(!same_kind(*a, *b), "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn a_ticket_is_never_the_tick() {
        let tickets: Vec<u32> = (0..4).map(|_| stash(Cheat::Heal)).collect();
        assert!(tickets.iter().all(|&t| t != 0 && t != TICK));
        assert_eq!(take_stashed(tickets[2]), Some(Cheat::Heal));
        assert_eq!(take_stashed(tickets[2]), None);
    }
}
