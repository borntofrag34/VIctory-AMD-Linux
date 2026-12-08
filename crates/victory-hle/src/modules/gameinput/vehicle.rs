//! Where the player sits, for the keyboard-and-mouse layer's vehicle keys
//! (`VICTORY_KBM_GTA=1`), and the vehicle camera's auto-centre held off.
//! Build 1.0.2.1 only (the retail build `run.rs` knows; image offsets from the
//! preferred base `0x1_4000_0000`). Without the layer, or with nothing below
//! asked for, nothing is installed and nothing of the title is read.
//!
//! - Keyboard driving (`keyboard_driving` in `controls.ini`, on in Classic
//!   PC; `VICTORY_KEYBOARD_DRIVING` wins over the file): in the driver's seat
//!   of a car, boat or bike the stand-in pad drives (`controls` makes it
//!   from `situation`).
//! - Pilot-seat keys (`flight_*`, bound by Classic PC): in the pilot's seat of
//!   a plane or helicopter.
//! - The vehicle camera's auto-centre (`vehicle_auto_center` in
//!   `controls.ini`, `VICTORY_VEHICLE_AUTO_CENTER` winning over it): `1`, the
//!   default, is the title's own; `0` keeps the camera where the player left
//!   it while in a vehicle; `auto` keeps it there for 1.5 s after the mouse
//!   last moved, then lets the title centre it again. The follow camera's one
//!   call to its auto-centre update (`+0x7c5ee1: call +0xb69900`) is
//!   redirected through a thunk (`victory_loader::callhook::redirect_call`);
//!   while held, the update's outputs are put back to the heading and pitch it
//!   was given and its springs set at rest.
//!
//! - The weapon the player holds, on foot, when `lmb_melee` or an
//!   `ads_sensitivity` other than 1 asks for it (`controls`): the local
//!   player's weapon component (`0x4b` of the peds' component table) holds
//!   the equipped weapon's hash at `+0x1714`; `WEAPON_UNARMED`
//!   (`0xa2719263`) is no weapon (larp's `is_unarmed`, ab2b8f9c, "weapon
//!   read from #776").
//!
//! Where the player sits is read on the input poll thread every 30 ms
//! (`refresh`), through `ReadProcessMemory` (a bad pointer fails the read
//! instead of faulting), and kept for the pad and for the camera hook, which
//! runs on the title's camera thread and reads only that cached answer.
//!
//! Ported from ReTerryDavis/ReVIctory `crates/victory-hle/src/vehicle.rs`
//! (d8d805e, f015b67: the seat read, the auto-centre hold and its switches'
//! names) and gamingwithhomie/larp `crates/larp-hle/src/vehicle.rs` (37fa8a2b,
//! last changed in 6410ff7e: the same, the cinematic camera read, the
//! auto-centre's `auto` mode), both from tyr0nsur/Darner (TrustNo1), all
//! GPL-3.0-or-later. Changed here: reads through `ReadProcessMemory`, the seat
//! read once per poll and cached for the hook, the hook only on the call
//! (larp's `redirect_call`) and only when the switch holds the camera.
//!
//! Checked against our `game_scarlett_master.exe` (2026-12-08, through its
//! section table): `+0x7c5ee1` is `e8 1a 3a 3a 00`, the call to `+0xb69900`,
//! after `mov rcx, rsi ; mov edx, ebx`, and is that function's only direct
//! caller; the function begins `56 57 53 48 83 ec 20 48 8b 81 d8 00 00 00
//! 48 89 ce 48 8b 89 e0 00 00 00` (it reads the heading and pitch pointers at
//! `+0xd8` / `+0xe0` and its output pointer at `+0xe8`, as held here). Every
//! global read below lies in `.data`'s zero-filled part and is read by the
//! title's code (RIP-relative). No other patch of ours touches these bytes.
//!
//! The weapon read, checked the same day: the title's getter of a ped's
//! component `0x4b` (`+0x4f3a1d0`: the ped handle's type bits `0x60000`,
//! `imul` by the stride at `+0xabbeecc`, `add ecx, 0x4b` into the map at
//! `+0xabbeed8`, the pool at `[+0xabbeee8] + 0x4b0` and its element size at
//! `+0x4b8`) has 775 direct callers; one of them (`+0xc170c0`) takes the
//! local player (`+0xab56e38`), that component, the weapon manager in it
//! (`+0x1410`) and compares what is held with `0xa2719263` (the constant at
//! `+0xc171b5`, and stored as the default at `+0xc17292` / `+0xc172a1`).
//! The field `+0x1714` (`+0x304` of that manager) is larp's, found at run
//! time (#776): no instruction of the title reads it right after that
//! getter, so it is checked against the element size before it is read.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

// Title globals, image offsets (preferred base `0x1_4000_0000`).
const UI_FRONTEND_ACTIVE: u64 = 0x0984_8c01;
const USER_PAUSE: u64 = 0x0abb_e2e0;
const MENU_PAUSE: u64 = 0x0abb_e2e1;
const SYS_PAUSE: u64 = 0x0744_6278;
const LOCAL_PLAYER: u64 = 0x0ab5_6e38;

/// The follow camera's call to its auto-centre update, and the update.
const AUTO_CENTER_CALL_SITE: usize = 0x007c_5ee1;
const AUTO_CENTER_UPDATE: usize = 0x00b6_9900;

/// The camera directors (larp): gameplay, the two cinematic ones, and the
/// one rendered; `+0x258` a director's render state (below 3: rendering or
/// blending), `+0x25e` its paused flag.
const CAM_GAMEPLAY_DIRECTOR: u64 = 0x099f_ece8;
const CAM_CINEMATIC_DIRECTOR: u64 = 0x098c_1470;
const CAM_CINEMATIC_ALT_DIRECTOR: u64 = 0x098c_1478;
const CAM_DOMINANT_DIRECTOR: u64 = 0x098c_14e8;
const CAM_DIR_RENDER_STATE_OFF: u64 = 0x258;
const CAM_DIR_PAUSED_OFF: u64 = 0x25e;

const ENTITY_TYPE_VEHICLE: u8 = 2;
const ENTITY_TYPE_PED: u8 = 3;
const INVALID_HANDLE_IDX: u32 = 0x0001_ffff;
/// The vehicle's model info (`[veh + 0x20]`): `(u8 [+0x99] & 7) == 5` is a
/// vehicle's; `u32 [+0x1dc]` its type (1 plane, 5 helicopter, 6 blimp).
const MODEL_TYPE_MASK: u8 = 0x07;
const MODEL_TYPE_VEHICLE: u8 = 5;
const VEH_MODEL_TYPE_OFF: u64 = 0x1dc;
const VEH_TYPE_AIRCRAFT_MASK: u32 = 0x62;
/// The peds' component table: stride (u32), map (*u16), pools.
const PED_COMP_STRIDE: u64 = 0x0abb_eecc;
const PED_COMP_MAP: u64 = 0x0abb_eed8;
const PED_COMP_POOLS: u64 = 0x0abb_eee8;
const PED_COMP_VEH_ALT: u64 = 0x46;
const PED_COMP_VEHICLE: u64 = 0x47;
/// The ped's weapon component, the equipped weapon's hash in it, and the
/// hash of no weapon (`WEAPON_UNARMED`).
const PED_COMP_WEAPON: u64 = 0x4b;
const PED_WEAPON_HASH_OFF: u64 = 0x1714;
const WEAPON_UNARMED_HASH: u32 = 0xa271_9263;
const PED_IN_VEHICLE_BIT: u32 = 0x20;
/// The ped pool, and the entity pools' ped entry.
const PED_POOL: u64 = 0x0abb_6918;
const ENTITY_POOL_PED: u64 = 0x0abb_e7d8;
/// The per-entity-type component registry (32 entries); `+0x77` the seat
/// component's slot.
const GLOBAL_COMP_REGISTRY: u64 = 0x0abb_f3b0;
const GLOBAL_COMP_REG_STRIDE: u64 = 0x238;
const VEH_SEAT_COMP_SLOT_OFF: u64 = 0x77;

/// The furthest byte of the image read here (the registry's last entry).
const LAST_READ: u64 = GLOBAL_COMP_REGISTRY + 32 * GLOBAL_COMP_REG_STRIDE;

/// How long `auto` keeps the camera where the mouse left it.
const AUTO_CENTER_IDLE_US: u64 = 1_500_000;
/// The seat is read again this long after the last read (a seat changes in
/// seconds; each read is some 10 to 25 `ReadProcessMemory` calls).
const REFRESH_US: u64 = 30_000;
/// The camera hook trusts the poll's seat this long (the poll runs every
/// 8 ms; a stalled poll lets the title centre as usual).
const SEAT_MAX_AGE_US: u64 = 100_000;

/// The image, once it is the retail build and something here is wanted
/// (0: nothing installed, nothing of the title read).
static BASE: AtomicUsize = AtomicUsize::new(0);
/// Keyboard driving is on: the cinematic camera is read at the wheel.
static KEYBOARD_DRIVING: AtomicBool = AtomicBool::new(false);
/// The poll's last seat ([`seat_code`]; 0: not read) and when (µs, 0: never).
static SEAT: AtomicU8 = AtomicU8::new(0);
static SEAT_US: AtomicU64 = AtomicU64::new(0);
/// At the wheel with the cinematic camera rendering.
static CINEMATIC: AtomicBool = AtomicBool::new(false);
/// The weapon is read (`lmb_melee` / `ads_sensitivity`), and the poll's last
/// answer on foot ([`unarmed_code`]; 0: not known).
static WEAPON: AtomicBool = AtomicBool::new(false);
static UNARMED: AtomicU8 = AtomicU8::new(0);
/// The auto-centre hook is in, its mode, and its after stub.
static AC_HOOKED: AtomicBool = AtomicBool::new(false);
static AC_MODE: AtomicU8 = AtomicU8::new(0);
static AC_AFTER: AtomicUsize = AtomicUsize::new(0);
/// When the captured mouse last moved (µs, 0: never), for `auto`.
static LAST_MOTION_US: AtomicU64 = AtomicU64::new(0);
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

fn now_us() -> u64 {
    START.elapsed().as_micros() as u64 + 1
}

/// Where the local player sits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Seat {
    /// On foot, out of play, or no player.
    #[default]
    None,
    /// The driver's seat of a car, boat or bike.
    Driver,
    /// The pilot's seat of a plane, helicopter or blimp.
    AircraftPilot,
    /// A vehicle, but not the driver's seat.
    Passenger,
}

/// A seat as [`SEAT`] keeps it: 0 when it was not read.
fn seat_code(seat: Option<Seat>) -> u8 {
    match seat {
        None => 0,
        Some(Seat::None) => 1,
        Some(Seat::Driver) => 2,
        Some(Seat::AircraftPilot) => 3,
        Some(Seat::Passenger) => 4,
    }
}

fn seat_of_code(code: u8) -> Option<Seat> {
    match code {
        1 => Some(Seat::None),
        2 => Some(Seat::Driver),
        3 => Some(Seat::AircraftPilot),
        4 => Some(Seat::Passenger),
        _ => None,
    }
}

/// Whether the player holds no weapon as [`UNARMED`] keeps it: 0 when not
/// known.
fn unarmed_code(unarmed: Option<bool>) -> u8 {
    match unarmed {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    }
}

fn unarmed_of_code(code: u8) -> Option<bool> {
    match code {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// What `vehicle_auto_center` / `VICTORY_VEHICLE_AUTO_CENTER` ask of the
/// vehicle camera (larp's `AutoCenterMode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoCenter {
    /// `1`: the title's own auto-centre (the default).
    #[default]
    On,
    /// `auto`: held for 1.5 s after mouse motion, then the title centres.
    Auto,
    /// `0`: never centred while in a vehicle.
    Off,
}

impl AutoCenter {
    /// larp's spellings: `1` / `on` / `true` / `yes`, `0` / `off` / `false` /
    /// `no`, `auto` / `delay` / `pc`; anything else is not a mode.
    pub(super) fn parse(value: &str) -> Option<AutoCenter> {
        match value.trim().to_ascii_lowercase().as_str() {
            "1" | "on" | "true" | "yes" => Some(AutoCenter::On),
            "0" | "off" | "false" | "no" => Some(AutoCenter::Off),
            "auto" | "delay" | "pc" => Some(AutoCenter::Auto),
            _ => None,
        }
    }

    /// Its `controls.ini` value.
    pub(super) fn name(self) -> &'static str {
        match self {
            AutoCenter::On => "1",
            AutoCenter::Auto => "auto",
            AutoCenter::Off => "0",
        }
    }

    fn code(self) -> u8 {
        match self {
            AutoCenter::On => 0,
            AutoCenter::Auto => 1,
            AutoCenter::Off => 2,
        }
    }

    fn of_code(code: u8) -> AutoCenter {
        match code {
            1 => AutoCenter::Auto,
            2 => AutoCenter::Off,
            _ => AutoCenter::On,
        }
    }

    /// Whether the update is held now, the mouse having last moved at
    /// `last_move_us` (0: never).
    fn bypass(self, last_move_us: u64, now_us: u64) -> bool {
        match self {
            AutoCenter::On => false,
            AutoCenter::Off => true,
            AutoCenter::Auto => {
                last_move_us != 0 && now_us.saturating_sub(last_move_us) < AUTO_CENTER_IDLE_US
            }
        }
    }
}

/// Where the player is, as the stand-in pad needs it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Situation {
    /// The seat, `None` when it is not read (nothing here installed: the
    /// layer's vehicle keys are off, or not the retail build).
    pub(super) seat: Option<Seat>,
    /// At the wheel, the cinematic camera is rendering (its prompts want the
    /// triggers and the handbrake key's own button).
    pub(super) cinematic: bool,
    /// The weapon / radio wheel or a menu may be up (`mousehook`'s hint).
    pub(super) wheel_open: bool,
    /// On foot, whether the player holds no weapon (`Some(true)`) or one
    /// (`Some(false)`); `None` when not read (in a vehicle, out of play, the
    /// weapon not asked for).
    pub(super) unarmed: Option<bool>,
}

/// The poll's last answer; `Situation::default()` when nothing is installed.
pub(super) fn situation() -> Situation {
    if BASE.load(Ordering::Acquire) == 0 {
        return Situation::default();
    }
    Situation {
        seat: seat_of_code(SEAT.load(Ordering::Acquire)),
        cinematic: CINEMATIC.load(Ordering::Relaxed),
        wheel_open: wheel_open(),
        unarmed: unarmed_of_code(UNARMED.load(Ordering::Relaxed)),
    }
}

#[cfg(windows)]
fn wheel_open() -> bool {
    super::mousehook::wheel_open_hint()
}

#[cfg(not(windows))]
fn wheel_open() -> bool {
    false
}

/// Reads where the player sits, for [`situation`] and the camera hook; on
/// the input poll thread, outside the hub's locks. One atomic load when
/// nothing is installed.
pub(super) fn refresh() {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    #[cfg(windows)]
    {
        let last = SEAT_US.load(Ordering::Acquire);
        if last != 0 && now_us().saturating_sub(last) < REFRESH_US {
            return;
        }
        let driving = KEYBOARD_DRIVING.load(Ordering::Relaxed);
        let (seat, cinematic) = read_situation(&Title, base as u64, driving);
        CINEMATIC.store(cinematic, Ordering::Relaxed);
        let code = seat_code(Some(seat));
        if SEAT.swap(code, Ordering::AcqRel) != code {
            tracing::info!(?seat, "vehicle controls: seat");
        }
        let unarmed = if WEAPON.load(Ordering::Relaxed) && seat == Seat::None {
            unarmed_in(&Title, base as u64)
        } else {
            None
        };
        let code = unarmed_code(unarmed);
        if UNARMED.swap(code, Ordering::Relaxed) != code {
            tracing::info!(
                ?unarmed,
                "vehicle controls: unarmed on foot (None: not known)"
            );
        }
        SEAT_US.store(now_us(), Ordering::Release);
    }
}

/// Records that the captured mouse moved now (for `auto`); one atomic load
/// unless the hook is in with `auto`.
pub(super) fn note_mouse_motion() {
    if AC_HOOKED.load(Ordering::Relaxed)
        && AutoCenter::of_code(AC_MODE.load(Ordering::Relaxed)) == AutoCenter::Auto
    {
        LAST_MOTION_US.store(now_us(), Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Reading the title: fallible reads, so the walk is tested on an arena.
// ---------------------------------------------------------------------------

/// Memory the seat is read from (also the world map's check, `mapmouse`).
pub(super) trait Mem {
    /// `N` bytes at `at`, `None` where nothing can be read.
    fn bytes<const N: usize>(&self, at: u64) -> Option<[u8; N]>;

    fn read_u8(&self, at: u64) -> Option<u8> {
        self.bytes::<1>(at).map(|b| b[0])
    }

    fn read_u16(&self, at: u64) -> Option<u16> {
        self.bytes::<2>(at).map(u16::from_le_bytes)
    }

    fn read_u32(&self, at: u64) -> Option<u32> {
        self.bytes::<4>(at).map(u32::from_le_bytes)
    }

    fn read_u64(&self, at: u64) -> Option<u64> {
        self.bytes::<8>(at).map(u64::from_le_bytes)
    }
}

/// Our own process, through `ReadProcessMemory`.
#[cfg(windows)]
pub(super) struct Title;

#[cfg(windows)]
impl Mem for Title {
    fn bytes<const N: usize>(&self, at: u64) -> Option<[u8; N]> {
        super::mousehook::read::<N>(usize::try_from(at).ok()?)
    }
}

/// A plausible title pointer: in the user half, 4-byte aligned.
fn ptr_ok(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 3) == 0
}

fn ptr_ok_u16(at: u64) -> bool {
    at >= 0x1_0000 && (at >> 47) == 0 && (at & 1) == 0
}

/// The title is in play: no front end or pause, and a local player.
fn in_play(m: &impl Mem, base: u64) -> Option<bool> {
    Some(
        m.read_u8(base + UI_FRONTEND_ACTIVE)? == 0
            && m.read_u8(base + USER_PAUSE)? == 0
            && m.read_u8(base + MENU_PAUSE)? == 0
            && m.read_u8(base + SYS_PAUSE)? == 0
            && m.read_u64(base + LOCAL_PLAYER)? != 0,
    )
}

/// The component `comp` of entity `ent_idx` in a component table.
fn ecs_slot(
    m: &impl Mem,
    ent_idx: u64,
    stride: u64,
    map: u64,
    pools: u64,
    comp: u64,
) -> Option<u64> {
    ecs_slot_sized(m, ent_idx, stride, map, pools, comp).map(|(at, _)| at)
}

/// [`ecs_slot`], and the size of the component's elements.
fn ecs_slot_sized(
    m: &impl Mem,
    ent_idx: u64,
    stride: u64,
    map: u64,
    pools: u64,
    comp: u64,
) -> Option<(u64, u64)> {
    if ent_idx == u64::from(INVALID_HANDLE_IDX)
        || !(1..=512).contains(&stride)
        || comp >= stride
        || !ptr_ok_u16(map)
        || !ptr_ok(pools)
    {
        return None;
    }
    let slot = m.read_u16(map + (ent_idx * stride + comp) * 2)?;
    if slot == 0xffff {
        return None;
    }
    let pool_base = m.read_u64(pools + comp * 16)?;
    let elem_size = m.read_u64(pools + comp * 16 + 8)?;
    if !ptr_ok(pool_base) || !(1..=0x4_0000).contains(&elem_size) {
        return None;
    }
    let at = pool_base.checked_add(u64::from(slot).checked_mul(elem_size)?)?;
    ptr_ok(at).then_some((at, elem_size))
}

/// A ped's component `comp`.
fn ped_comp(m: &impl Mem, base: u64, ped_handle: u32, comp: u64) -> Option<u64> {
    ped_comp_sized(m, base, ped_handle, comp).map(|(at, _)| at)
}

/// [`ped_comp`], and the size of the component's elements.
fn ped_comp_sized(m: &impl Mem, base: u64, ped_handle: u32, comp: u64) -> Option<(u64, u64)> {
    // The handle's type bits of a ped entity.
    if ped_handle & 0x003e_0000 != 0x0006_0000 {
        return None;
    }
    let stride = u64::from(m.read_u32(base + PED_COMP_STRIDE)?);
    let map = m.read_u64(base + PED_COMP_MAP)?;
    let pools = m.read_u64(base + PED_COMP_POOLS)?;
    ecs_slot_sized(
        m,
        u64::from(ped_handle & INVALID_HANDLE_IDX),
        stride,
        map,
        pools,
        comp,
    )
}

/// Whether the local player holds no weapon (larp's `is_unarmed`): `None`
/// out of play or where a step does not read.
fn unarmed_in(m: &impl Mem, base: u64) -> Option<bool> {
    if in_play(m, base) != Some(true) {
        return None;
    }
    let player = m.read_u64(base + LOCAL_PLAYER)?;
    if !ptr_ok(player) || m.read_u8(player + 0x30)? != ENTITY_TYPE_PED {
        return None;
    }
    let handle = m.read_u32(player + 0x9c)?;
    let (comp, elem_size) = ped_comp_sized(m, base, handle, PED_COMP_WEAPON)?;
    if elem_size < PED_WEAPON_HASH_OFF + 4 {
        return None;
    }
    Some(m.read_u32(comp + PED_WEAPON_HASH_OFF)? == WEAPON_UNARMED_HASH)
}

/// The ped a seat's reference names, from the ped pool.
fn ped_from_pool_ref(m: &impl Mem, base: u64, ped_ref: u32) -> Option<u64> {
    let idx = ped_ref & INVALID_HANDLE_IDX;
    if idx == INVALID_HANDLE_IDX {
        return None;
    }
    let mut pool = m.read_u64(base + PED_POOL)?;
    if !ptr_ok(pool) {
        pool = m.read_u64(base + ENTITY_POOL_PED)?;
    }
    if !ptr_ok(pool) {
        return None;
    }
    let storage = m.read_u64(pool)?;
    let elem_size = u64::from(m.read_u32(pool + 0x08)?);
    let flags = m.read_u64(pool + 0x28)?;
    let occupied = m.read_u32(pool + 0x30)?;
    if !ptr_ok(storage) || !ptr_ok(flags) || occupied == 0 || !(1..=0x4_0000).contains(&elem_size) {
        return None;
    }
    let flag = m.read_u32(flags + u64::from(idx) * 4)?;
    if flag & occupied != occupied || flag & 0x07fe_0000 != ped_ref & 0xfffe_0000 {
        return None;
    }
    let ped = storage.checked_add(u64::from(idx).checked_mul(elem_size)?)?;
    (ptr_ok(ped) && m.read_u8(ped + 0x30)? == ENTITY_TYPE_PED).then_some(ped)
}

/// The vehicle the ped `player` is in.
fn vehicle_ped_is_in(m: &impl Mem, base: u64, player: u64, ped_handle: u32) -> Option<u64> {
    if m.read_u8(player + 0x30)? != ENTITY_TYPE_PED {
        return None;
    }
    if let Some(comp) = ped_comp(m, base, ped_handle, PED_COMP_VEHICLE) {
        let flags = m.read_u32(comp + 0x10)?;
        let veh = m.read_u64(comp + 0x898)?;
        if flags & PED_IN_VEHICLE_BIT != 0
            && ptr_ok(veh)
            && m.read_u8(veh + 0x30)? == ENTITY_TYPE_VEHICLE
        {
            return Some(veh);
        }
    }
    let comp = ped_comp(m, base, ped_handle, PED_COMP_VEH_ALT)?;
    if m.read_u8(comp + 0xdb2)? & 1 == 0 {
        return None;
    }
    let veh = m.read_u64(comp + 0xda0)?;
    (ptr_ok(veh) && m.read_u8(veh + 0x30)? == ENTITY_TYPE_VEHICLE).then_some(veh)
}

/// A vehicle's seat component.
fn veh_seat_comp(m: &impl Mem, base: u64, veh_handle: u32) -> Option<u64> {
    // The handle's type bits of a vehicle entity.
    if veh_handle & 0x003e_0000 != 0x0004_0000 {
        return None;
    }
    let ent_idx = u64::from(veh_handle & INVALID_HANDLE_IDX);
    let type_idx = u64::from((veh_handle >> 17) & 0x1f);
    let reg = base + GLOBAL_COMP_REGISTRY + type_idx * GLOBAL_COMP_REG_STRIDE;
    let stride = u64::from(m.read_u32(reg + 0x14)?);
    let comp = m.read_u8(reg + VEH_SEAT_COMP_SLOT_OFF)?;
    if comp == 0xff {
        return None;
    }
    let map = m.read_u64(reg + 0x20)?;
    let pools = m.read_u64(reg + 0x30)?;
    ecs_slot(m, ent_idx, stride, map, pools, u64::from(comp))
}

/// Whether `player` holds the driver's seat of `veh`.
fn is_driver_of(m: &impl Mem, base: u64, veh: u64, player: u64) -> Option<bool> {
    let veh_handle = m.read_u32(veh + 0x9c)?;
    let seats = veh_seat_comp(m, base, veh_handle)? + 0x40;
    let driver_seat = u64::from(m.read_u8(seats)?);
    if driver_seat > 0x0f {
        return Some(false);
    }
    let ped_ref = m.read_u32(seats + 0x44 + driver_seat * 4)?;
    Some(ped_from_pool_ref(m, base, ped_ref) == Some(player))
}

/// Whether `veh` is a plane, helicopter or blimp.
fn is_aircraft(m: &impl Mem, veh: u64) -> Option<bool> {
    let veh = veh & !0x0f;
    if !ptr_ok(veh) {
        return Some(false);
    }
    let model = m.read_u64(veh + 0x20)?;
    if !ptr_ok(model) || m.read_u8(model + 0x99)? & MODEL_TYPE_MASK != MODEL_TYPE_VEHICLE {
        return Some(false);
    }
    let kind = m.read_u32(model + VEH_MODEL_TYPE_OFF)?;
    Some(kind <= 6 && (VEH_TYPE_AIRCRAFT_MASK >> kind) & 1 != 0)
}

/// Where the local player sits (in play), every unreadable step on foot.
fn seat_in(m: &impl Mem, base: u64) -> Seat {
    let Some(player) = m.read_u64(base + LOCAL_PLAYER) else {
        return Seat::None;
    };
    if !ptr_ok(player) {
        return Seat::None;
    }
    let Some(handle) = m.read_u32(player + 0x9c) else {
        return Seat::None;
    };
    let Some(veh) = vehicle_ped_is_in(m, base, player, handle) else {
        return Seat::None;
    };
    if is_driver_of(m, base, veh, player) != Some(true) {
        return Seat::Passenger;
    }
    if is_aircraft(m, veh) == Some(true) {
        Seat::AircraftPilot
    } else {
        Seat::Driver
    }
}

/// Whether the director at `dir` renders (the dominant one, or one blending
/// in and not paused).
fn director_rendering(m: &impl Mem, dir: u64, dominant: u64) -> bool {
    if !ptr_ok(dir) {
        return false;
    }
    if dir == dominant {
        return true;
    }
    match (
        m.read_u32(dir + CAM_DIR_RENDER_STATE_OFF),
        m.read_u8(dir + CAM_DIR_PAUSED_OFF),
    ) {
        (Some(state), Some(paused)) => paused == 0 && state < 3,
        _ => false,
    }
}

/// Whether the cinematic camera (or another non-gameplay director) renders.
fn cinematic_in(m: &impl Mem, base: u64) -> bool {
    let global = |off: u64| m.read_u64(base + off).unwrap_or(0);
    let dominant = global(CAM_DOMINANT_DIRECTOR);
    let gameplay = global(CAM_GAMEPLAY_DIRECTOR);
    director_rendering(m, global(CAM_CINEMATIC_DIRECTOR), dominant)
        || director_rendering(m, global(CAM_CINEMATIC_ALT_DIRECTOR), dominant)
        || (ptr_ok(dominant) && ptr_ok(gameplay) && dominant != gameplay)
}

/// The seat and, at the wheel with keyboard driving, the cinematic camera.
fn read_situation(m: &impl Mem, base: u64, driving: bool) -> (Seat, bool) {
    if in_play(m, base) != Some(true) {
        return (Seat::None, false);
    }
    let seat = seat_in(m, base);
    let cinematic = driving && seat == Seat::Driver && cinematic_in(m, base);
    (seat, cinematic)
}

// ---------------------------------------------------------------------------
// The auto-centre hold.
// ---------------------------------------------------------------------------

/// Whether the player sat in a vehicle at the poll's last, recent read.
fn in_vehicle_now() -> bool {
    let at = SEAT_US.load(Ordering::Acquire);
    at != 0
        && now_us().saturating_sub(at) <= SEAT_MAX_AGE_US
        && matches!(
            seat_of_code(SEAT.load(Ordering::Relaxed)),
            Some(Seat::Driver | Seat::AircraftPilot | Seat::Passenger)
        )
}

/// A damped spring (0x1c bytes) at rest at `val`.
///
/// # Safety
/// `spring` points into the live auto-centre.
unsafe fn reset_spring(spring: *mut u8, val: f32) {
    // SAFETY: the caller's.
    unsafe {
        spring.cast::<f32>().write_unaligned(val);
        spring.add(0x04).cast::<f32>().write_unaligned(0.0);
        spring.add(0x10).cast::<f32>().write_unaligned(val);
        spring.add(0x18).cast::<f32>().write_unaligned(1.0);
    }
}

/// The auto-centre's outputs held at `(h, p)`, its springs at rest.
///
/// # Safety
/// `ac` is the live auto-centre whose update just returned.
unsafe fn hold(ac: u64, h: f32, p: f32) {
    let out = [h, p, 0.0f32, 0.0f32];
    // SAFETY: the caller's; the output pointer is checked before use.
    unsafe {
        let out_ptr = ((ac + 0xe8) as *const u64).read_unaligned();
        if ptr_ok(out_ptr) {
            (out_ptr as *mut [f32; 4]).write_unaligned(out);
        }
        let a = ac as *mut u8;
        a.add(0xf0).cast::<[f32; 4]>().write_unaligned(out);
        reset_spring(a.add(0x48), 0.0);
        reset_spring(a.add(0x64), 0.0);
        reset_spring(a.add(0x80), h);
        reset_spring(a.add(0x9c), p);
        a.add(0x178).cast::<f32>().write_unaligned(0.0);
    }
}

/// The heading and pitch the auto-centre at `ac` follows, when its update is
/// to be held (flag 0, the player in a vehicle).
#[cfg(windows)]
fn auto_center_state(ac: u64, flag: u64) -> Option<(f32, f32)> {
    let mode = AutoCenter::of_code(AC_MODE.load(Ordering::Relaxed));
    if !mode.bypass(LAST_MOTION_US.load(Ordering::Relaxed), now_us())
        || flag & 0xff != 0
        || !ptr_ok(ac)
        || !in_vehicle_now()
    {
        return None;
    }
    // SAFETY: `ac + 0xd8` / `ac + 0xe0` hold the pointers to the current
    // heading and pitch, which the update reads first thing (its bytes,
    // checked: `mov rax, [rcx+0xd8] ; ... ; mov rcx, [rcx+0xe0]`); each is
    // checked before it is read through.
    let (h, p) = unsafe {
        let h_ptr = ((ac + 0xd8) as *const u64).read_unaligned();
        let p_ptr = ((ac + 0xe0) as *const u64).read_unaligned();
        if !ptr_ok(h_ptr) || !ptr_ok(p_ptr) {
            return None;
        }
        (
            (h_ptr as *const f32).read_unaligned(),
            (p_ptr as *const f32).read_unaligned(),
        )
    };
    (h.is_finite() && p.is_finite()).then_some((h, p))
}

#[cfg(windows)]
thread_local! {
    /// Auto-centre updates held on this thread:
    /// `(real return, auto-centre, heading, pitch)`.
    static AC_CALLS: std::cell::RefCell<Vec<(u64, u64, f32, f32)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Before the auto-centre update `(rcx = auto-centre, dl = flag)`: when it
/// is to be held, keeps the heading and pitch it follows and takes its
/// return, so [`ac_returned`] puts them back.
///
/// # Safety
/// `callhook`'s saved volatile registers and stack return slot.
#[cfg(windows)]
unsafe extern "C" fn ac_entered(regs: *mut victory_loader::callhook::Regs) {
    // SAFETY: `callhook`'s saved volatile registers and stack return slot.
    let regs = unsafe { &mut *regs };
    let (ac, flag) = (regs.rcx, regs.rdx);
    let Ok(Some((h, p))) = std::panic::catch_unwind(move || auto_center_state(ac, flag)) else {
        return;
    };
    AC_CALLS.with(|c| c.borrow_mut().push((regs.ret, ac, h, p)));
    regs.ret = AC_AFTER.load(Ordering::Relaxed) as u64;
}

/// After a held update: back to the caller, the outputs and springs held.
///
/// # Safety
/// Called by `callhook`'s after stub with the update's `rax` and the
/// writable return-address slot.
#[cfg(windows)]
unsafe extern "C" fn ac_returned(_rax: u64, slot: *mut u64) {
    let Some((ret, ac, h, p)) = AC_CALLS.with(|c| c.borrow_mut().pop()) else {
        std::process::abort();
    };
    // SAFETY: the after stub's return-address slot on the stack.
    unsafe { *slot = ret };
    // The hook must never unwind into the title's stack.
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: `ac` was checked in `auto_center_state` for this call.
        unsafe { hold(ac, h, p) }
    });
}

/// Redirects the auto-centre call (its bytes are checked first).
///
/// # Safety
/// As [`install_if_asked`].
#[cfg(windows)]
unsafe fn install_auto_center(base: usize, mode: AutoCenter) {
    use victory_loader::callhook;
    let site = base + AUTO_CENTER_CALL_SITE;
    let stub = match callhook::after_stub(ac_returned, site) {
        Ok(stub) => stub,
        Err(e) => {
            tracing::warn!(error = %e, "vehicle camera: no after stub; the title's auto-centre stays");
            return;
        }
    };
    AC_AFTER.store(stub, Ordering::Relaxed);
    AC_MODE.store(mode.code(), Ordering::Release);
    // SAFETY: the caller's promise; `redirect_call` checks the five bytes are
    // that call before it writes anything.
    match unsafe { callhook::redirect_call(site, base + AUTO_CENTER_UPDATE, ac_entered) } {
        Ok(()) => {
            AC_HOOKED.store(true, Ordering::Release);
            tracing::info!(
                at = format_args!("{:#x}", 0x1_4000_0000usize + AUTO_CENTER_CALL_SITE),
                mode = mode.name(),
                "vehicle camera: auto-centre held in vehicles (VICTORY_VEHICLE_AUTO_CENTER / vehicle_auto_center)"
            );
        }
        Err(e) => tracing::warn!(
            error = %e,
            "vehicle camera: the auto-centre call is not the expected one (another build?); the title's auto-centre stays"
        ),
    }
}

/// Turns on what the layer's controls ask for: the seat read (keyboard
/// driving, pilot-seat keys, and the weapon on foot for `lmb_melee` and
/// `ads_sensitivity`) and the auto-centre hold. Nothing without
/// `VICTORY_KBM_GTA=1`, nothing asked, or another build than the retail one.
///
/// # Safety
/// `base` is the mapped title image of `size` bytes and no title thread runs
/// yet.
#[cfg(windows)]
pub unsafe fn install_if_asked(base: usize, size: usize, retail: bool) {
    if !super::kbm() {
        return;
    }
    let controls = super::controls::current();
    let driving = controls.keyboard_driving;
    let flight = controls.flight_keys();
    let mode = controls.auto_center;
    let weapon = controls.weapon_read();
    if !driving && !flight && !weapon && mode == AutoCenter::On {
        return;
    }
    if !retail {
        tracing::warn!(
            "vehicle controls: the title build is not the one these offsets are for: no keyboard driving, flight keys, weapon read or auto-centre switch"
        );
        return;
    }
    if LAST_READ as usize > size || AUTO_CENTER_CALL_SITE + 5 > size {
        tracing::warn!("vehicle controls: the title's globals lie outside the image");
        return;
    }
    KEYBOARD_DRIVING.store(driving, Ordering::Relaxed);
    WEAPON.store(weapon, Ordering::Relaxed);
    BASE.store(base, Ordering::Release);
    tracing::info!(
        keyboard_driving = driving,
        flight_keys = flight,
        weapon_read = weapon,
        "vehicle controls: where the player sits is read (VICTORY_KBM_GTA)"
    );
    if mode != AutoCenter::On {
        // SAFETY: the caller's promise.
        unsafe { install_auto_center(base, mode) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Sparse memory: bytes not written read as zero.
    #[derive(Default)]
    struct Arena(BTreeMap<u64, u8>);

    impl Arena {
        fn put(&mut self, at: u64, bytes: &[u8]) {
            for (i, &b) in bytes.iter().enumerate() {
                self.0.insert(at + i as u64, b);
            }
        }
        fn u8(&mut self, at: u64, v: u8) {
            self.put(at, &[v]);
        }
        fn u16(&mut self, at: u64, v: u16) {
            self.put(at, &v.to_le_bytes());
        }
        fn u32(&mut self, at: u64, v: u32) {
            self.put(at, &v.to_le_bytes());
        }
        fn u64(&mut self, at: u64, v: u64) {
            self.put(at, &v.to_le_bytes());
        }
    }

    impl Mem for Arena {
        fn bytes<const N: usize>(&self, at: u64) -> Option<[u8; N]> {
            let mut out = [0u8; N];
            for (i, b) in out.iter_mut().enumerate() {
                *b = self.0.get(&(at + i as u64)).copied().unwrap_or(0);
            }
            Some(out)
        }
    }

    const BASE_AT: u64 = 0x1_4000_0000;

    /// A player at the wheel of a vehicle: the ped's vehicle component, the
    /// vehicle's seat component and the ped pool, as the title lays them.
    fn at_the_wheel(aircraft: bool) -> Arena {
        let mut m = Arena::default();
        let (idx, vidx) = (3u64, 5u64);
        // The ped pool: the player is its entry `idx`.
        let (pool, storage, flags, elem) =
            (0x2000_0000u64, 0x2100_0000u64, 0x2200_0000u64, 0x400u64);
        let player = storage + idx * elem;
        m.u64(BASE_AT + PED_POOL, pool);
        m.u64(pool, storage);
        m.u32(pool + 0x08, elem as u32);
        m.u64(pool + 0x28, flags);
        m.u32(pool + 0x30, 1);
        let ped_ref = 0x0006_0000 | idx as u32;
        m.u32(flags + idx * 4, 0x0006_0001);
        m.u8(player + 0x30, ENTITY_TYPE_PED);
        m.u32(player + 0x9c, ped_ref);
        m.u64(BASE_AT + LOCAL_PLAYER, player);
        // The ped's vehicle component.
        let (map, pools, comps, stride) = (0x2300_0000u64, 0x2400_0000u64, 0x2500_0000u64, 0x50u64);
        m.u32(BASE_AT + PED_COMP_STRIDE, stride as u32);
        m.u64(BASE_AT + PED_COMP_MAP, map);
        m.u64(BASE_AT + PED_COMP_POOLS, pools);
        m.u16(map + (idx * stride + PED_COMP_VEHICLE) * 2, 2);
        m.u16(map + (idx * stride + PED_COMP_VEH_ALT) * 2, 0xffff);
        m.u64(pools + PED_COMP_VEHICLE * 16, comps);
        m.u64(pools + PED_COMP_VEHICLE * 16 + 8, 0x900);
        let comp = comps + 2 * 0x900;
        let veh = 0x2600_0000u64;
        m.u32(comp + 0x10, PED_IN_VEHICLE_BIT);
        m.u64(comp + 0x898, veh);
        m.u8(veh + 0x30, ENTITY_TYPE_VEHICLE);
        // The vehicle's seat component (entity type 2), the player at seat 1.
        let veh_handle = 0x0004_0000 | vidx as u32;
        m.u32(veh + 0x9c, veh_handle);
        let reg = BASE_AT + GLOBAL_COMP_REGISTRY + 2 * GLOBAL_COMP_REG_STRIDE;
        let (vmap, vpools, seats) = (0x2700_0000u64, 0x2800_0000u64, 0x2900_0000u64);
        m.u32(reg + 0x14, 0x10);
        m.u8(reg + VEH_SEAT_COMP_SLOT_OFF, 4);
        m.u64(reg + 0x20, vmap);
        m.u64(reg + 0x30, vpools);
        m.u16(vmap + (vidx * 0x10 + 4) * 2, 0);
        m.u64(vpools + 4 * 16, seats);
        m.u64(vpools + 4 * 16 + 8, 0x100);
        m.u8(seats + 0x40, 1);
        m.u32(seats + 0x40 + 0x44 + 4, ped_ref);
        // The model: a car, or a helicopter (type 5).
        let model = 0x2a00_0000u64;
        m.u64(veh + 0x20, model);
        m.u8(model + 0x99, MODEL_TYPE_VEHICLE);
        m.u32(model + VEH_MODEL_TYPE_OFF, if aircraft { 5 } else { 0 });
        m
    }

    #[test]
    fn the_seat_is_read_through_the_components() {
        let m = at_the_wheel(false);
        assert_eq!(read_situation(&m, BASE_AT, true), (Seat::Driver, false));
        let m = at_the_wheel(true);
        assert_eq!(read_situation(&m, BASE_AT, true).0, Seat::AircraftPilot);
        // Someone else at the wheel: a passenger.
        let mut m = at_the_wheel(false);
        m.u32(0x2900_0000 + 0x40 + 0x44 + 4, 0x0006_0004);
        assert_eq!(seat_in(&m, BASE_AT), Seat::Passenger);
        // Out of the vehicle: on foot.
        let mut m = at_the_wheel(false);
        m.u32(0x2500_0000 + 2 * 0x900 + 0x10, 0);
        assert_eq!(seat_in(&m, BASE_AT), Seat::None);
        // Paused, or no player: nothing is read.
        let mut m = at_the_wheel(false);
        m.u8(BASE_AT + USER_PAUSE, 1);
        assert_eq!(read_situation(&m, BASE_AT, true), (Seat::None, false));
        assert_eq!(
            read_situation(&Arena::default(), BASE_AT, true),
            (Seat::None, false)
        );
    }

    #[test]
    fn the_weapon_held_is_read_on_foot() {
        // On foot: the vehicle component says no vehicle.
        let mut m = at_the_wheel(false);
        m.u32(0x2500_0000 + 2 * 0x900 + 0x10, 0);
        assert_eq!(unarmed_in(&m, BASE_AT), None);
        // The player (entry 3) has a weapon component.
        let (pools, weapons, stride) = (0x2400_0000u64, 0x2b00_0000u64, 0x50u64);
        m.u16(0x2300_0000 + (3 * stride + PED_COMP_WEAPON) * 2, 1);
        m.u64(pools + PED_COMP_WEAPON * 16, weapons);
        m.u64(pools + PED_COMP_WEAPON * 16 + 8, 0x2000);
        let hash_at = weapons + 0x2000 + PED_WEAPON_HASH_OFF;
        m.u32(hash_at, WEAPON_UNARMED_HASH);
        assert_eq!(unarmed_in(&m, BASE_AT), Some(true));
        m.u32(hash_at, 0xd5dc_4865);
        assert_eq!(unarmed_in(&m, BASE_AT), Some(false));
        // Elements too small for the field: not known.
        m.u64(pools + PED_COMP_WEAPON * 16 + 8, PED_WEAPON_HASH_OFF);
        assert_eq!(unarmed_in(&m, BASE_AT), None);
        // Paused: not known.
        m.u64(pools + PED_COMP_WEAPON * 16 + 8, 0x2000);
        m.u8(BASE_AT + MENU_PAUSE, 1);
        assert_eq!(unarmed_in(&m, BASE_AT), None);
        for unarmed in [None, Some(false), Some(true)] {
            assert_eq!(unarmed_of_code(unarmed_code(unarmed)), unarmed);
        }
    }

    #[test]
    fn the_cinematic_camera_is_the_dominant_director() {
        let mut m = at_the_wheel(false);
        let (gameplay, cinematic) = (0x3000_0000u64, 0x3100_0000u64);
        m.u64(BASE_AT + CAM_GAMEPLAY_DIRECTOR, gameplay);
        m.u64(BASE_AT + CAM_CINEMATIC_DIRECTOR, cinematic);
        m.u32(cinematic + CAM_DIR_RENDER_STATE_OFF, 3);
        m.u64(BASE_AT + CAM_DOMINANT_DIRECTOR, gameplay);
        assert_eq!(read_situation(&m, BASE_AT, true), (Seat::Driver, false));
        m.u64(BASE_AT + CAM_DOMINANT_DIRECTOR, cinematic);
        assert_eq!(read_situation(&m, BASE_AT, true), (Seat::Driver, true));
        // Without keyboard driving it is not asked.
        assert_eq!(read_situation(&m, BASE_AT, false), (Seat::Driver, false));
    }

    #[test]
    fn the_auto_centre_modes() {
        for (text, mode) in [
            ("1", AutoCenter::On),
            (" ON ", AutoCenter::On),
            ("true", AutoCenter::On),
            ("0", AutoCenter::Off),
            ("off", AutoCenter::Off),
            ("no", AutoCenter::Off),
            ("auto", AutoCenter::Auto),
            ("PC", AutoCenter::Auto),
        ] {
            assert_eq!(AutoCenter::parse(text), Some(mode), "{text:?}");
            assert_eq!(AutoCenter::of_code(mode.code()), mode);
        }
        assert_eq!(AutoCenter::parse("2"), None);
        assert_eq!(AutoCenter::parse(""), None);
        assert!(!AutoCenter::On.bypass(100, 200));
        assert!(AutoCenter::Off.bypass(0, 10_000_000));
        // `auto`: no motion yet, the title centres; within 1.5 s it is held.
        assert!(!AutoCenter::Auto.bypass(0, 500_000));
        assert!(AutoCenter::Auto.bypass(1_000_000, 2_499_999));
        assert!(!AutoCenter::Auto.bypass(1_000_000, 2_500_000));
    }

    #[test]
    fn seats_keep_their_codes() {
        for seat in [
            None,
            Some(Seat::None),
            Some(Seat::Driver),
            Some(Seat::AircraftPilot),
            Some(Seat::Passenger),
        ] {
            assert_eq!(seat_of_code(seat_code(seat)), seat);
        }
        // Nothing installed in the tests: the seat is not read.
        assert_eq!(situation(), Situation::default());
    }

    #[test]
    fn holding_the_auto_centre_rests_its_springs_at_the_kept_heading() {
        let mut center = [0u64; 0x40];
        let mut out = [0u64; 2];
        let ac = center.as_mut_ptr() as usize;
        let out_ptr = out.as_mut_ptr() as usize;
        // SAFETY: both are our allocations, large enough for the offsets used.
        unsafe {
            ((ac + 0xe8) as *mut u64).write_unaligned(out_ptr as u64);
            hold(ac as u64, 1.5, -0.25);
        }
        // SAFETY: `out` is four f32 of our allocation.
        let held = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<f32>(), 4) };
        assert_eq!(held, [1.5, -0.25, 0.0, 0.0]);
        let val = |off: usize| {
            // SAFETY: inside our allocation, 4-byte aligned offsets.
            unsafe { ((ac + off) as *const f32).read_unaligned() }
        };
        assert_eq!((val(0xf0), val(0xf4)), (1.5, -0.25));
        for spring in [0x48, 0x64] {
            assert_eq!(
                (val(spring), val(spring + 0x10), val(spring + 0x18)),
                (0.0, 0.0, 1.0)
            );
        }
        assert_eq!((val(0x80), val(0x9c), val(0x178)), (1.5, -0.25, 0.0));
    }
}
