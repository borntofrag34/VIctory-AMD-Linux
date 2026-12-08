//! The cheats, made by the game's own functions on its task queue 4, and the
//! tick that keeps the toggles on (every 120 ms while one is on).
//!
//! Ported from ReTerryDavis/ReVIctory `crates/victory-hle/src/title_cheats.rs`
//! (main, GPL-3.0-or-later): `apply`, `periodic_tick`, the god modes
//! (`set_entity_full_godmode`, `set_vehicle_godmode`), infinite ammo
//! (`set_ped_infinite_ammo`, `refill_ammo_once`), the waypoint teleport and
//! its wait for the ground (`teleport_to_waypoint`, `tick_pending_teleport`),
//! the clock and the weather (`set_weather_immediate`, locked,
//! `clear_weather_override`); the overlay feed's calls are log lines here.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

use super::sites::*;
use super::{Cheat, millis_since_start, peek};

static GOD: AtomicBool = AtomicBool::new(false);
static LAST_GOD_PED: AtomicUsize = AtomicUsize::new(0);
static GOD_REFILLS: AtomicU64 = AtomicU64::new(0);
static GOD_LOGGED: AtomicU64 = AtomicU64::new(0);
static VEH_GOD: AtomicBool = AtomicBool::new(false);
static LAST_GOD_VEH: AtomicUsize = AtomicUsize::new(0);
static INF_AMMO: AtomicBool = AtomicBool::new(false);
static NEVER_WANTED: AtomicBool = AtomicBool::new(false);
static CLOCK_FROZEN: AtomicBool = AtomicBool::new(false);

/// A waypoint teleport waiting for the ground's collision to stream in
/// before the player (or vehicle) is let down onto it.
struct PendingTeleport {
    wx: f32,
    wy: f32,
    in_vehicle: bool,
    started_ms: u64,
    last_probe_ms: u64,
    probe_step: usize,
}

static TELEPORT_PENDING: AtomicBool = AtomicBool::new(false);
static PENDING_TELEPORT: Mutex<Option<PendingTeleport>> = Mutex::new(None);

/// Whether a toggle is on (or a teleport waits): the tick is due then.
pub(super) fn ticking() -> bool {
    GOD.load(Relaxed)
        || VEH_GOD.load(Relaxed)
        || INF_AMMO.load(Relaxed)
        || NEVER_WANTED.load(Relaxed)
        || TELEPORT_PENDING.load(Relaxed)
}

/// What a key asks for now: a toggle the other way from where it is.
pub(super) fn toggled(cheat: Cheat) -> Cheat {
    match cheat {
        Cheat::Invincible(_) => Cheat::Invincible(!GOD.load(Relaxed)),
        Cheat::VehicleInvincible(_) => Cheat::VehicleInvincible(!VEH_GOD.load(Relaxed)),
        Cheat::InfiniteAmmo(_) => Cheat::InfiniteAmmo(!INF_AMMO.load(Relaxed)),
        Cheat::NeverWanted(_) => Cheat::NeverWanted(!NEVER_WANTED.load(Relaxed)),
        Cheat::FreezeClock(_) => Cheat::FreezeClock(!CLOCK_FROZEN.load(Relaxed)),
        Cheat::FreeCam(_) => Cheat::FreeCam(!super::freecam::on()),
        other => other,
    }
}

/// Turns a toggle on before the player is there (`VICTORY_CHEATS_ON`): the
/// tick makes it once the game has a player.
pub(super) fn on_at_start(cheat: Cheat) -> bool {
    let flag = match cheat {
        Cheat::Invincible(_) => &GOD,
        Cheat::VehicleInvincible(_) => &VEH_GOD,
        Cheat::InfiniteAmmo(_) => &INF_AMMO,
        Cheat::NeverWanted(_) => &NEVER_WANTED,
        _ => return false,
    };
    flag.store(true, Relaxed);
    true
}

type Entity = unsafe extern "system" fn(usize);
type EntityToComponent = unsafe extern "system" fn(u32) -> usize;
type SetWanted = unsafe extern "system" fn(usize, i32, u8, u8, u8);
type Guard = unsafe extern "system" fn(u32) -> u8;

/// The game's function at `at` in the image at `base`.
///
/// # Safety
/// `T` is the function pointer type of the function there (compared at
/// load, `sites::verify`).
pub(super) unsafe fn game<T: Copy>(base: usize, at: usize) -> T {
    // SAFETY: by the caller; `T` is a function pointer type.
    unsafe { std::mem::transmute_copy::<usize, T>(&(base + at)) }
}

/// Writes `value` at `at` if it can be read (a live object of the game's).
fn poke<T: Copy>(at: usize, value: T) {
    if peek(at, size_of::<T>()).is_some() {
        // SAFETY: readable just now; an object's field the game writes too.
        unsafe { std::ptr::write_volatile(at as *mut T, value) };
    }
}

fn player(base: usize) -> usize {
    peek(base + PLAYER_PED, 8).unwrap_or(0) as usize
}

fn vehicle(base: usize) -> usize {
    peek(base + PLAYER_VEHICLE, 8).unwrap_or(0) as usize
}

fn wanted_level(base: usize, ped: usize) -> Option<i32> {
    let id = peek(ped + ENTITY_ID, 4)? as u32;
    // SAFETY: compared at load.
    let component = unsafe { game::<EntityToComponent>(base, WANTED_OF)(id) };
    (component != 0)
        .then(|| peek(component + WANTED_LEVEL, 4).map(|v| v as i32))
        .flatten()
}

/// The player's health and its most.
fn health(base: usize, ped: usize) -> Option<(f32, f32)> {
    type HealthOf = unsafe extern "system" fn(usize, u8) -> usize;
    // SAFETY: compared at load.
    let component = unsafe { game::<HealthOf>(base, HEALTH_OF)(ped, 0) };
    if component == 0 {
        return None;
    }
    let f = |at: usize| peek(component + at, 4).map(|v| f32::from_bits(v as u32));
    Some((f(0x40)?, f(0x38)?))
}

fn clear_wanted(base: usize, ped: usize) {
    // SAFETY: compared at load; the game's own clear (level 0).
    unsafe { game::<SetWanted>(base, SET_WANTED)(ped, 0, 1, 1, 1) };
}

/// The most stars: 0 while never wanted is on, the game's 5 otherwise.
fn sync_max_wanted_level(base: usize) {
    let max = if NEVER_WANTED.load(Relaxed) { 0 } else { 5 };
    type SetMaxWanted = unsafe extern "system" fn(i32);
    // SAFETY: compared at load; clamps to 0..=6 and keeps the game's global.
    unsafe { game::<SetMaxWanted>(base, WANTED_SET_MAX_LEVEL)(max) };
}

/// An entity health layer's invincibility byte (`layer + 0x3c`, its key at
/// `layer + 0x3d`), encoded as the game encodes it.
fn encode_layer_invincible(key: u8, invincible: bool) -> u8 {
    let b: u8 = if invincible { 0xef } else { 0xff };
    let c = key.rotate_left(1);
    let lo = u32::from(c & 3);
    let rot = ((u32::from(b) << (lo ^ 3)) | (u32::from(b) >> (lo + 5))) as u8;
    rot ^ c
}

/// Every health layer of `entity` made invincible (or mortal again).
fn set_all_health_layers_invincible(base: usize, entity: usize, invincible: bool) {
    type HealthOf = unsafe extern "system" fn(usize, u8) -> usize;
    // SAFETY: compared at load.
    let component = unsafe { game::<HealthOf>(base, HEALTH_OF)(entity, 0) };
    if component == 0 {
        return;
    }
    let count = peek(component + 4, 4).map(|v| v as u32 as i32).unwrap_or(0);
    let layers = peek(component + 8, 8).unwrap_or(0) as usize;
    if count <= 0 || count > 32 || layers == 0 {
        return;
    }
    for i in 0..count as usize {
        let layer = layers + i * 0x44;
        if let Some(key) = peek(layer + 0x3d, 1) {
            poke(layer + 0x3c, encode_layer_invincible(key as u8, invincible));
        }
    }
}

/// Full invincibility of the player's ped by the game's own functions: the
/// damage proofs, its invincibility, the damage controller's "cannot be
/// damaged" and every health layer; off undoes each.
fn set_entity_full_godmode(base: usize, entity: usize, on: bool) {
    if entity == 0 {
        return;
    }
    if peek(entity + 0x30, 1) == Some(2) {
        set_vehicle_godmode(base, entity, on);
        return;
    }
    type ApplyProofs = unsafe extern "system" fn(usize, u32);
    type SetFullInvincible = unsafe extern "system" fn(usize, usize, u8);
    // The layer update the full invincibility calls reads `*(controller +
    // 0x68)` unchecked: only with it there.
    let has_layers =
        |controller: usize| controller != 0 && peek(controller + 0x68, 8).unwrap_or(0) != 0;
    let Some(id) = peek(entity + ENTITY_ID, 4) else {
        return;
    };
    if on {
        // SAFETY: compared at load; attaches the damageable component itself.
        unsafe {
            game::<ApplyProofs>(base, ENTITY_APPLY_DAMAGE_PROOF_MASK)(entity, ALL_DAMAGE_PROOFS)
        };
    }
    // SAFETY: compared at load.
    let component =
        unsafe { game::<EntityToComponent>(base, ECS_GET_DAMAGEABLE_COMPONENT)(id as u32) };
    let controller = if component != 0 {
        peek(component + 0x20, 8).unwrap_or(0) as usize
    } else {
        0
    };
    if on {
        if component != 0 && has_layers(controller) {
            // SAFETY: compared at load.
            unsafe {
                game::<Entity>(base, ENTITY_ENABLE_INVINCIBILITY)(entity);
                game::<SetFullInvincible>(base, ENTITY_SET_FULL_INVINCIBLE)(
                    controller, component, 1,
                );
            }
            set_all_health_layers_invincible(base, entity, true);
        } else {
            set_vehicle_godmode(base, entity, true);
        }
    } else if component != 0 && controller != 0 {
        if let Some(mask) = peek(controller + 0x218, 4) {
            poke(controller + 0x218, mask as u32 & !ALL_DAMAGE_PROOFS);
        }
        if has_layers(controller) {
            // SAFETY: compared at load.
            unsafe {
                game::<SetFullInvincible>(base, ENTITY_SET_FULL_INVINCIBLE)(
                    controller, component, 0,
                )
            };
            set_all_health_layers_invincible(base, entity, false);
            // SAFETY: compared at load.
            unsafe { game::<Entity>(base, ENTITY_DISABLE_INVINCIBILITY)(entity) };
        } else {
            set_vehicle_godmode(base, entity, false);
        }
    }
}

/// Invincibility of a vehicle (entity type 2): the proofs component's
/// invincible and proof bits, the damageable component's damage flags,
/// chassis and tyre bit and every part's "damageable" byte.
fn set_vehicle_godmode(base: usize, vehicle: usize, on: bool) {
    if vehicle == 0 || peek(vehicle + 0x30, 1) != Some(2) {
        return;
    }
    let Some(id) = peek(vehicle + ENTITY_ID, 4) else {
        return;
    };
    let id = id as u32;
    let proofs = if on {
        type EnsureProofs = unsafe extern "system" fn(usize) -> usize;
        // SAFETY: compared at load; any entity.
        unsafe { game::<EnsureProofs>(base, ENTITY_ENSURE_PROOFS_COMPONENT)(vehicle) }
    } else {
        // SAFETY: compared at load; a lookup.
        unsafe { game::<EntityToComponent>(base, ENTITY_GET_PROOFS_COMPONENT)(id) }
    };
    if proofs != 0
        && let Some(mask) = peek(proofs + 0x10, 4)
    {
        let mask = mask as u32;
        let next = if on {
            mask | ENTITY_PROOFS_VEHICLE_GODMODE
        } else {
            mask & !ENTITY_PROOFS_VEHICLE_GODMODE
        };
        poke(proofs + 0x10, next);
    }
    // SAFETY: compared at load.
    let mut component =
        unsafe { game::<EntityToComponent>(base, ECS_GET_DAMAGEABLE_COMPONENT)(id) };
    if component == 0 && on {
        let manager = peek(base + ECS_COMPONENT_MANAGER, 8).unwrap_or(0) as usize;
        if manager != 0 {
            type EnsureDamageable = unsafe extern "system" fn(usize, usize) -> usize;
            // SAFETY: compared at load; what the game calls on vehicles.
            component = unsafe {
                game::<EnsureDamageable>(base, ENTITY_ENSURE_DAMAGEABLE_COMPONENT)(manager, vehicle)
            };
        }
    }
    if component == 0 {
        return;
    }
    if let Some(flags) = peek(component + 0x2b0, 1) {
        let flags = flags as u8;
        poke(
            component + 0x2b0,
            if on { flags | 0x07 } else { flags & !0x07 },
        );
    }
    if let Some(bits) = peek(component + 0x10, 4) {
        let bits = bits as u32;
        poke(
            component + 0x10,
            if on { bits & !0x0002 } else { bits | 0x0002 },
        );
    }
    let parts = peek(component + 0x14c, 4).unwrap_or(0) as usize;
    let list = peek(component + 0x150, 8).unwrap_or(0) as usize;
    if list != 0 && parts > 0 && parts <= 256 {
        // 0: immune, 1: damageable.
        for i in 0..parts {
            poke(list + i * 0x20 + 0x18, u8::from(!on));
        }
    }
}

/// Whether a script or the game took a vehicle's invincibility back.
fn vehicle_godmode_needs_refresh(base: usize, vehicle: usize) -> bool {
    if vehicle == 0 || peek(vehicle + 0x30, 1) != Some(2) {
        return false;
    }
    let Some(id) = peek(vehicle + ENTITY_ID, 4) else {
        return false;
    };
    // SAFETY: compared at load; lookups.
    let proofs = unsafe { game::<EntityToComponent>(base, ENTITY_GET_PROOFS_COMPONENT)(id as u32) };
    if proofs == 0
        || peek(proofs + 0x10, 4).unwrap_or(0) as u32 & ENTITY_PROOFS_VEHICLE_GODMODE
            != ENTITY_PROOFS_VEHICLE_GODMODE
    {
        return true;
    }
    // SAFETY: as above.
    let component =
        unsafe { game::<EntityToComponent>(base, ECS_GET_DAMAGEABLE_COMPONENT)(id as u32) };
    if component == 0
        || peek(component + 0x2b0, 1).unwrap_or(0) & 0x07 != 0x07
        || peek(component + 0x10, 4).unwrap_or(0) & 0x0002 != 0
    {
        return true;
    }
    let parts = peek(component + 0x14c, 4).unwrap_or(0) as usize;
    let list = peek(component + 0x150, 8).unwrap_or(0) as usize;
    list != 0 && parts > 0 && parts <= 256 && peek(list + 0x18, 1).unwrap_or(1) != 0
}

/// Whether a script or the game took the player's invincibility back.
fn entity_godmode_needs_refresh(base: usize, entity: usize) -> bool {
    let Some(id) = peek(entity + ENTITY_ID, 4) else {
        return false;
    };
    // SAFETY: compared at load; a lookup.
    let component =
        unsafe { game::<EntityToComponent>(base, ECS_GET_DAMAGEABLE_COMPONENT)(id as u32) };
    if component == 0 {
        return true;
    }
    let controller = peek(component + 0x20, 8).unwrap_or(0) as usize;
    if controller == 0 {
        return true;
    }
    let invincible = peek(controller + 0x89, 1).unwrap_or(0);
    let can_be_damaged = peek(controller + 0x124, 1).unwrap_or(1);
    let proofs = peek(controller + 0x218, 4).unwrap_or(0) as u32;
    invincible != 1 || can_be_damaged != 0 || proofs & ALL_DAMAGE_PROOFS != ALL_DAMAGE_PROOFS
}

/// The game's vehicle repair and each part's: how many parts.
fn repair_vehicle(base: usize, vehicle: usize) -> Result<usize, String> {
    // SAFETY: compared at load (what the game's heal cheat calls).
    unsafe { game::<Entity>(base, REPAIR_VEHICLE)(vehicle) };
    let id = peek(vehicle + ENTITY_ID, 4).ok_or("the vehicle cannot be read")? as u32;
    // SAFETY: compared at load.
    let parts = unsafe { game::<EntityToComponent>(base, VEHICLE_PARTS)(id) };
    let count = if parts == 0 {
        0
    } else {
        peek(parts + 0xc4, 4).unwrap_or(0) as usize
    };
    let list = if count == 0 {
        0
    } else {
        peek(parts + 0xc8, 8).unwrap_or(0) as usize
    };
    if list == 0 {
        return Ok(0);
    }
    for i in 0..count {
        // SAFETY: compared at load; the parts the cheat repairs.
        unsafe { game::<Entity>(base, REPAIR_PART)(list + i * 0x14) };
    }
    Ok(count)
}

/// The inventory's infinite ammo boolean as the game encodes it (`+0x44c`,
/// its key at `+0x44d`).
fn decode_infinite_ammo(key: u8, val: u8) -> bool {
    let c = key.rotate_left(1);
    let shift = u32::from((c & 3) + 5);
    let b = (val ^ c).rotate_left(4).rotate_left(shift);
    (!b) & 1 != 0
}

fn encode_infinite_ammo(key: u8, on: bool) -> u8 {
    let c = key.rotate_left(1);
    let shift = u32::from((c & 3) + 5);
    let target: u8 = if on { 0x00 } else { 0xff };
    target.rotate_right(shift).rotate_right(4) ^ c
}

/// The player's weapon manager's infinite clip bit and infinite ammo
/// boolean, set (or cleared) as the game reads them: whether it was there.
fn set_ped_infinite_ammo(base: usize, ped: usize, on: bool) -> bool {
    let Some(id) = peek(ped + ENTITY_ID, 4) else {
        return false;
    };
    // SAFETY: compared at load.
    let manager = unsafe { game::<EntityToComponent>(base, PED_WEAPON_MGR)(id as u32) };
    if manager == 0 {
        return false;
    }
    let (Some(clip), Some(val), Some(key)) = (
        peek(manager + 0x44e, 1),
        peek(manager + 0x44c, 1),
        peek(manager + 0x44d, 1),
    ) else {
        return false;
    };
    let (clip, val, key) = (clip as u8, val as u8, key as u8);
    let want = if on { clip | 1 } else { clip & !1 };
    if want != clip {
        poke(manager + 0x44e, want);
    }
    if decode_infinite_ammo(key, val) != on {
        poke(manager + 0x44c, encode_infinite_ammo(key, on));
    }
    true
}

/// Tops a weapon's clip and reserve up (or a thrown weapon's count).
fn refill_weapon(base: usize, weapon: usize) -> bool {
    if weapon == 0 {
        return false;
    }
    let Some(flags) = peek(weapon + 0x11cb, 1) else {
        return false;
    };
    if flags & 2 == 0 {
        // Thrown weapons, rockets: a count at +0x31a.
        let Some(count) = peek(weapon + 0x31a, 2).map(|v| v as u16 as i16) else {
            return false;
        };
        if !(0..10).contains(&count) {
            return false;
        }
        poke(weapon + 0x31a, 25_i16);
        return true;
    }
    let Some(clip_size) = peek(weapon + 0x11a0, 4).map(|v| v as u32 as i32) else {
        return false;
    };
    if clip_size <= 0 || clip_size > 10_000 {
        return false;
    }
    let (Some(slots), Some(index), Some(list)) = (
        peek(weapon + 0x330, 2),
        peek(weapon + 0x338, 4),
        peek(weapon + 0x328, 8),
    ) else {
        return false;
    };
    let (index, list) = (index as u32, list as usize);
    if list == 0 || index >= slots as u32 {
        return false;
    }
    let slot = list + index as usize * 0x14;
    let (Some(in_clip), Some(total)) = (peek(slot + 0x0c, 4), peek(slot + 0x10, 4)) else {
        return false;
    };
    let (in_clip, total) = (in_clip as u32 as i32, total as u32 as i32);
    let mut changed = false;
    let reserve = clip_size.saturating_mul(4);
    if total < reserve {
        poke(slot + 0x10, reserve);
        changed = true;
    }
    if in_clip < clip_size {
        type SetClip = unsafe extern "system" fn(usize, i32, u32);
        // SAFETY: compared at load; clamps to the clip, keeps the inventory.
        unsafe { game::<SetClip>(base, WEAPON_SET_AMMO_IN_CLIP)(weapon, clip_size, u32::MAX) };
        changed = true;
    }
    changed
}

/// The weapon in hand and the vehicle's weapon topped up.
fn refill_ammo(base: usize, ped: usize) -> bool {
    type GetEquipped = unsafe extern "system" fn(usize) -> usize;
    type GetVehicleWeapon = unsafe extern "system" fn(u32, usize, *mut usize, *mut usize) -> u8;
    // SAFETY: compared at load.
    let equipped = unsafe { game::<GetEquipped>(base, PED_GET_EQUIPPED_WEAPON)(ped) };
    if equipped == 0 {
        return false;
    }
    let primary = peek(equipped + 0x78, 8).unwrap_or(0) as usize;
    let mut filled = refill_weapon(base, primary);
    if let Some(id) = peek(ped + ENTITY_ID, 4) {
        let (mut info, mut weapon) = (0usize, 0usize);
        // SAFETY: compared at load; room for both answers.
        let has = unsafe {
            game::<GetVehicleWeapon>(base, VEH_GET_WEAPON)(
                id as u32,
                equipped,
                &mut info,
                &mut weapon,
            )
        };
        if has != 0 && weapon != 0 && weapon != primary {
            filled |= refill_weapon(base, weapon);
        }
    }
    filled
}

pub(super) fn set_entity_frozen(target: usize, frozen: bool) {
    if let Some(flags) = peek(target + ENTITY_FROZEN_BYTE, 1) {
        let flags = flags as u8;
        let next = if frozen { flags | 1 } else { flags & !1 };
        if next != flags {
            poke(target + ENTITY_FROZEN_BYTE, next);
        }
    }
}

/// A position as the game takes it (x, y, z, w; 16-byte aligned).
#[repr(C, align(16))]
#[allow(dead_code)] // read by the game's code
pub(super) struct Vec4(pub(super) [f32; 4]);

/// Moves the player or the vehicle by the game's own world-position setters
/// (they keep the physics, the attachments and a vehicle's wheels right).
pub(super) fn warp(base: usize, target: usize, in_vehicle: bool, x: f32, y: f32, z: f32) {
    let to = Vec4([x, y, z, 0.0]);
    type SetWorldPos = unsafe extern "system" fn(usize, *const Vec4, u8, u8, u8);
    let at = if in_vehicle {
        VEH_SET_WORLD_POS
    } else {
        ENTITY_SET_WORLD_POS
    };
    // SAFETY: compared at load; five arguments, the fifth on the stack.
    unsafe { game::<SetWorldPos>(base, at)(target, &to, 1, 1, 1) };
}

fn clearance(in_vehicle: bool) -> f32 {
    if in_vehicle { 1.2 } else { 1.5 }
}

/// A ground height the game found (an area not streamed in gives -200 or 0;
/// 0 is taken after a while, for ground at sea level).
fn valid_ground_z(z: f32, allow_zero: bool) -> bool {
    z.is_finite() && z > -190.0 && (allow_zero || z.abs() > 0.05)
}

fn ground_z(base: usize, x: f32, y: f32) -> f32 {
    type GroundZ = unsafe extern "system" fn(f32, f32) -> f32;
    // SAFETY: compared at load.
    unsafe { game::<GroundZ>(base, GET_GROUND_Z)(x, y) }
}

fn mover(in_vehicle: bool) -> &'static str {
    if in_vehicle { "vehicle" } else { "player" }
}

fn teleport_to_waypoint(base: usize, ped: usize) -> Result<String, String> {
    type GpsGet = unsafe extern "system" fn() -> usize;
    type GpsActive = unsafe extern "system" fn(usize) -> u8;
    // SAFETY: compared at load.
    let gps = unsafe { game::<GpsGet>(base, GPS_WAYPOINT_GET)() };
    // SAFETY: as above.
    if gps == 0 || unsafe { game::<GpsActive>(base, GPS_WAYPOINT_ACTIVE)(gps) } == 0 {
        return Err("no waypoint on the map".to_owned());
    }
    let coordinate = |at: usize| peek(gps + at, 4).map(|v| f32::from_bits(v as u32));
    let (Some(wx), Some(wy)) = (coordinate(0x14), coordinate(0x18)) else {
        return Err("the waypoint cannot be read".to_owned());
    };
    if !wx.is_finite() || !wy.is_finite() {
        return Err("the waypoint's coordinates are not numbers".to_owned());
    }
    let car = vehicle(base);
    let (target, in_vehicle) = if car != 0 { (car, true) } else { (ped, false) };
    let gz = ground_z(base, wx, wy);
    if valid_ground_z(gz, false) {
        *PENDING_TELEPORT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        TELEPORT_PENDING.store(false, Relaxed);
        let z = gz + clearance(in_vehicle);
        warp(base, target, in_vehicle, wx, wy, z);
        set_entity_frozen(target, false);
        return Ok(format!(
            "{} moved to the waypoint ({wx:.0}, {wy:.0}, z {z:.1})",
            mover(in_vehicle)
        ));
    }
    // The ground there is not streamed in yet: held still at 60 m while it
    // comes, then let down onto it by the tick.
    warp(base, target, in_vehicle, wx, wy, 60.0);
    set_entity_frozen(target, true);
    let now = millis_since_start();
    *PENDING_TELEPORT.lock().unwrap_or_else(|e| e.into_inner()) = Some(PendingTeleport {
        wx,
        wy,
        in_vehicle,
        started_ms: now,
        last_probe_ms: now,
        probe_step: 0,
    });
    TELEPORT_PENDING.store(true, Relaxed);
    Ok(format!(
        "{} moved to ({wx:.0}, {wy:.0}); waiting for the ground there",
        mover(in_vehicle)
    ))
}

fn tick_pending_teleport(base: usize, ped: usize, now: u64) {
    const PROBE_EVERY_MS: u64 = 100;
    const ALLOW_ZERO_AFTER_MS: u64 = 900;
    const TIMEOUT_MS: u64 = 4000;
    const HOVER_HEIGHTS: [f32; 4] = [60.0, 25.0, 120.0, 15.0];
    let mut pending = PENDING_TELEPORT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = pending.as_mut() else {
        TELEPORT_PENDING.store(false, Relaxed);
        return;
    };
    let car = vehicle(base);
    let (target, in_vehicle) = if state.in_vehicle && car != 0 {
        (car, true)
    } else {
        (ped, false)
    };
    set_entity_frozen(target, true);
    let elapsed = now.saturating_sub(state.started_ms);
    if now.saturating_sub(state.last_probe_ms) < PROBE_EVERY_MS && elapsed < TIMEOUT_MS {
        return;
    }
    state.last_probe_ms = now;
    let (wx, wy) = (state.wx, state.wy);
    let gz = ground_z(base, wx, wy);
    let landed = if valid_ground_z(gz, elapsed >= ALLOW_ZERO_AFTER_MS) {
        Some(gz + clearance(in_vehicle))
    } else if elapsed >= TIMEOUT_MS {
        // No ground found (deep water): let down near sea level.
        Some(3.0)
    } else {
        None
    };
    if let Some(z) = landed {
        warp(base, target, in_vehicle, wx, wy, z);
        set_entity_frozen(target, false);
        *pending = None;
        TELEPORT_PENDING.store(false, Relaxed);
        tracing::info!(
            who = mover(in_vehicle),
            x = wx,
            y = wy,
            z,
            waited_ms = elapsed,
            "title cheats: teleport landed at the waypoint"
        );
        return;
    }
    // Another height every ~500 ms, so that both low ground and roads or
    // roofs above it stream in.
    state.probe_step += 1;
    if state.probe_step.is_multiple_of(5) {
        let z = HOVER_HEIGHTS[(state.probe_step / 5) % HOVER_HEIGHTS.len()];
        warp(base, target, in_vehicle, wx, wy, z);
        set_entity_frozen(target, true);
    }
}

/// The clock: hour, minute.
fn clock(base: usize) -> Option<(u32, u32)> {
    Some((
        peek(base + CLOCK_TIME, 4)? as u32,
        peek(base + CLOCK_TIME + 4, 4)? as u32,
    ))
}

fn move_clock(base: usize, forward: bool) -> Result<String, String> {
    let (hour, minute) = clock(base).ok_or("the clock cannot be read")?;
    if hour > 23 || minute > 59 {
        return Err(format!("the clock reads {hour}:{minute}"));
    }
    type SetClock = unsafe extern "system" fn(u32, u32, u32);
    let (to, at) = if forward {
        // The game's clock skip: the date moves on past midnight.
        ((hour + 1) % 24, ADVANCE_CLOCK)
    } else {
        ((hour + 23) % 24, SET_CLOCK_EXACT)
    };
    // SAFETY: compared at load; (hour, minute, second).
    unsafe { game::<SetClock>(base, at)(to, minute, 0) };
    Ok(match clock(base) {
        Some((h, m)) => format!("clock {hour:02}:{minute:02} -> {h:02}:{m:02}"),
        None => format!("clock set to {to:02}:{minute:02}"),
    })
}

fn freeze_clock(base: usize, on: bool) -> Result<String, String> {
    if peek(base + CLOCK_PAUSED, 1).is_none() {
        return Err("the clock's pause byte cannot be read".to_owned());
    }
    poke(base + CLOCK_PAUSED, u8::from(on));
    CLOCK_FROZEN.store(on, Relaxed);
    Ok(if on {
        "clock stopped"
    } else {
        "clock running again"
    }
    .to_owned())
}

/// The weather types blended from and to.
fn weather(base: usize) -> Option<(u32, u32)> {
    Some((
        peek(base + WEATHER_FROM, 4)? as u32,
        peek(base + WEATHER_TO, 4)? as u32,
    ))
}

/// The hash of weather type `index`'s name (its table entry's first word).
fn weather_hash(base: usize, index: u32) -> Option<u32> {
    let table = peek(base + WEATHER_TABLE, 8)? as usize;
    if table == 0 {
        return None;
    }
    peek(table + index as usize * 0x38, 4).map(|v| v as u32)
}

/// The weather type after the one coming (the last wraps to the first),
/// set at once and locked: the game's weather update and its calendar put
/// back whatever `+0x23720a0` (the game's own next weather) moved to.
fn next_weather(base: usize) -> Result<String, String> {
    let count = peek(base + WEATHER_COUNT, 4).map_or(0, |v| v as u32);
    if count == 0 || count > 256 {
        return Err(format!("the game has {count} weather types"));
    }
    let (from, to) = weather(base).ok_or("the weather cannot be read")?;
    let index = (to % count + 1) % count;
    type SetImmediate = unsafe extern "system" fn(u32, u32);
    // SAFETY: compared at load; (index, flags), the index below the count,
    // flags bit 0 the lock.
    unsafe { game::<SetImmediate>(base, WEATHER_SET_IMMEDIATE)(index, 1) };
    let hash = weather_hash(base, index).map_or_else(String::new, |h| format!(", hash {h:#010x}"));
    let locked = if peek(base + WEATHER_LOCKED, 1) == Some(1) {
        "locked"
    } else {
        "the lock byte not set"
    };
    Ok(match weather(base) {
        Some(now) => format!(
            "weather types {from}/{to} -> {}/{} (type {index} of 0..{count}{hash}, {locked})",
            now.0, now.1
        ),
        None => format!("weather type {index} of 0..{count}{hash}, {locked}"),
    })
}

/// The weather the game's own again: the forced type and the override
/// cleared, the lock and the hold off.
fn dynamic_weather(base: usize) -> String {
    let before = weather(base);
    type Clear = unsafe extern "system" fn();
    // SAFETY: compared at load; no arguments. The forced type first: the
    // override's clear would set it again.
    unsafe {
        game::<Clear>(base, WEATHER_CLEAR_FORCED)();
        game::<Clear>(base, WEATHER_CLEAR_OVERRIDE)();
    }
    poke(base + WEATHER_LOCKED, 0_u8);
    poke(base + WEATHER_HOLD_UNTIL_EPOCH, 0_i32);
    match (before, weather(base)) {
        (Some(was), Some(now)) => format!(
            "dynamic weather again (types {}/{} -> {}/{})",
            was.0, was.1, now.0, now.1
        ),
        _ => "dynamic weather again".to_owned(),
    }
}

/// Makes `cheat` (on the game's task queue 4): what it did, or why not.
pub(super) fn apply(base: usize, cheat: Cheat) -> Result<String, String> {
    let ped = player(base);
    let needs_player = !matches!(
        cheat,
        Cheat::NextWeather
            | Cheat::DynamicWeather
            | Cheat::HourForward
            | Cheat::HourBack
            | Cheat::FreezeClock(_)
            | Cheat::FreeCam(_)
            | Cheat::FieldOfView(_)
            | Cheat::Invincible(false)
            | Cheat::VehicleInvincible(false)
            | Cheat::InfiniteAmmo(false)
            | Cheat::NeverWanted(false)
    );
    if ped == 0 && needs_player {
        return Err("no player in the world yet".to_owned());
    }
    match cheat {
        Cheat::Invincible(on) => {
            GOD.store(on, Relaxed);
            if !on {
                LAST_GOD_PED.store(0, Relaxed);
                set_entity_full_godmode(base, ped, false);
                return Ok(format!(
                    "off ({} health refills while on)",
                    GOD_REFILLS.load(Relaxed)
                ));
            }
            GOD_REFILLS.store(0, Relaxed);
            set_entity_full_godmode(base, ped, true);
            LAST_GOD_PED.store(ped, Relaxed);
            if health(base, ped).is_some_and(|(now, most)| now < most) {
                // SAFETY: compared at load.
                unsafe { game::<Entity>(base, REFILL_HEALTH)(ped) };
            }
            Ok(match health(base, ped) {
                Some((now, most)) => format!("on ({now:.0}/{most:.0} health)"),
                None => "on".to_owned(),
            })
        }
        Cheat::VehicleInvincible(on) => {
            VEH_GOD.store(on, Relaxed);
            let car = vehicle(base);
            if on && car != 0 {
                set_vehicle_godmode(base, car, true);
                let _ = repair_vehicle(base, car);
            } else if car != 0 {
                set_vehicle_godmode(base, car, false);
            }
            LAST_GOD_VEH.store(if on { car } else { 0 }, Relaxed);
            Ok(match (on, car != 0) {
                (true, true) => "on (this vehicle repaired)",
                (true, false) => "on (for the next vehicle)",
                (false, _) => "off",
            }
            .to_owned())
        }
        Cheat::InfiniteAmmo(on) => {
            INF_AMMO.store(on, Relaxed);
            let set = ped != 0 && set_ped_infinite_ammo(base, ped, on);
            if !on {
                return Ok("off".to_owned());
            }
            let filled = refill_ammo(base, ped);
            Ok(format!(
                "on (the game's own flags {}; weapon in hand {})",
                if set { "set" } else { "not there yet" },
                if filled {
                    "topped up"
                } else {
                    "already full or none"
                }
            ))
        }
        Cheat::NeverWanted(on) => {
            NEVER_WANTED.store(on, Relaxed);
            sync_max_wanted_level(base);
            if on && ped != 0 {
                clear_wanted(base, ped);
            }
            Ok(if on {
                "on (most stars 0)"
            } else {
                "off (most stars 5)"
            }
            .to_owned())
        }
        Cheat::ClearWanted => {
            let before = wanted_level(base, ped);
            clear_wanted(base, ped);
            match (before, wanted_level(base, ped)) {
                (Some(was), Some(0)) => Ok(format!("wanted level {was} -> 0")),
                (_, Some(now)) => Err(format!("wanted level still {now}")),
                _ => Ok("wanted level cleared".to_owned()),
            }
        }
        Cheat::TeleportWaypoint => teleport_to_waypoint(base, ped),
        Cheat::HourForward => move_clock(base, true),
        Cheat::HourBack => move_clock(base, false),
        Cheat::FreezeClock(on) => freeze_clock(base, on),
        Cheat::NextWeather => next_weather(base),
        Cheat::DynamicWeather => Ok(dynamic_weather(base)),
        Cheat::Heal => {
            let id = peek(ped + ENTITY_ID, 4).ok_or("the player cannot be read")? as u32;
            // SAFETY: compared at load; the heal cheat's own guard.
            if unsafe { game::<Guard>(base, HEAL_GUARD)(id) } & 1 != 0 {
                return Err("the game does not heal the player now".to_owned());
            }
            let before = health(base, ped);
            // SAFETY: compared at load.
            unsafe { game::<Entity>(base, REFILL_HEALTH)(ped) };
            Ok(match (before, health(base, ped)) {
                (Some((was, _)), Some((now, most))) => {
                    format!("health {was:.0} -> {now:.0} (most {most:.0})")
                }
                _ => "health refilled".to_owned(),
            })
        }
        Cheat::RepairVehicle => {
            let car = vehicle(base);
            if car == 0 {
                return Err("not in a vehicle".to_owned());
            }
            Ok(format!(
                "vehicle repaired ({} parts)",
                repair_vehicle(base, car)?
            ))
        }
        Cheat::FreeCam(on) => super::freecam::toggle(base, on),
        Cheat::TeleportToFreeCam => super::freecam::teleport(base, ped),
        Cheat::FieldOfView(step) => super::freecam::field_of_view(step),
    }
}

/// Keeps the toggles on: the player's and the vehicle's invincibility
/// (again after a respawn, a change of vehicle or a script), health topped
/// up, ammunition, no wanted level; and a teleport's wait for the ground.
pub(super) fn tick(base: usize) {
    let ped = player(base);
    let now = millis_since_start();
    if GOD.load(Relaxed) && ped != 0 {
        if LAST_GOD_PED.swap(ped, Relaxed) != ped || entity_godmode_needs_refresh(base, ped) {
            set_entity_full_godmode(base, ped, true);
        }
        if let Some(id) = peek(ped + ENTITY_ID, 4)
            // SAFETY: compared at load.
            && unsafe { game::<Guard>(base, HEAL_GUARD)(id as u32) } & 1 == 0
            && let Some((was, most)) = health(base, ped)
            && was < most
        {
            // SAFETY: compared at load.
            unsafe { game::<Entity>(base, REFILL_HEALTH)(ped) };
            let refills = GOD_REFILLS.fetch_add(1, Relaxed) + 1;
            if now.saturating_sub(GOD_LOGGED.load(Relaxed)) >= 10_000 {
                GOD_LOGGED.store(now, Relaxed);
                tracing::info!(
                    refills,
                    was,
                    most,
                    "title cheats: invincibility refilled health"
                );
            }
        }
    }
    if NEVER_WANTED.load(Relaxed) {
        if peek(base + WANTED_MAX_LEVEL, 4).is_some_and(|v| v as u32 != 0) {
            sync_max_wanted_level(base);
        }
        if ped != 0 && wanted_level(base, ped).is_some_and(|w| w > 0) {
            clear_wanted(base, ped);
        }
    }
    if VEH_GOD.load(Relaxed) {
        let car = vehicle(base);
        if car != 0
            && (LAST_GOD_VEH.swap(car, Relaxed) != car || vehicle_godmode_needs_refresh(base, car))
        {
            set_vehicle_godmode(base, car, true);
            let _ = repair_vehicle(base, car);
        }
    }
    if INF_AMMO.load(Relaxed) && ped != 0 {
        let _ = set_ped_infinite_ammo(base, ped, true);
        let _ = refill_ammo(base, ped);
    }
    if TELEPORT_PENDING.load(Relaxed) && ped != 0 {
        tick_pending_teleport(base, ped, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infinite_ammo_encodes_as_it_decodes() {
        for key in 0..=255u8 {
            for on in [false, true] {
                assert_eq!(
                    decode_infinite_ammo(key, encode_infinite_ammo(key, on)),
                    on,
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn ground_heights_of_areas_not_streamed_in_are_refused() {
        assert!(!valid_ground_z(-200.0, true));
        assert!(!valid_ground_z(0.0, false));
        assert!(valid_ground_z(0.0, true));
        assert!(valid_ground_z(31.5, false));
        assert!(!valid_ground_z(f32::NAN, true));
    }
}
