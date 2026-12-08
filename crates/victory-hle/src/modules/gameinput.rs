//! `gameinput.dll`: input devices from the host. Gamepads come from XInput
//! (host slots 0-3); while none is connected, the keyboard drives one
//! stand-in gamepad (`FALLBACK_BUTTONS`). The keyboard is a device of its own
//! too. A poll thread turns host state into readings (a new one per change)
//! and runs device callbacks on connect and disconnect.
//!
//! With `VICTORY_KBM_GTA=1` (off by default) the stand-in pad is a PC
//! keyboard-and-mouse layer instead: keys from `controls.ini` ([`controls`]),
//! the captured mouse turning the right stick (or the title's camera itself,
//! `VICTORY_MOUSE_CAMERA`, [`mousehook`]), its buttons the triggers and
//! shoulders, its wheel the D-pad; at the wheel of a vehicle the keys drive
//! and in the pilot's seat they fly ([`vehicle`]); on the world map the
//! mouse is let go and drives the map's cursor (`mapmouse`). Ported from
//! ReTerryDavis/ReVIctory `gameinput.rs` and `vehicle.rs` (d8d805e, f015b67:
//! the mouse look, its capture and button edges, the seat read) and
//! gamingwithhomie/larp `gameinput/mouse.rs` and `vehicle.rs` (37fa8a2b: the
//! bindings, the click that captures, the wheel, keyboard driving), both
//! GPL-3.0-or-later; the map's mouse from larp `mapmouse.rs` (Darner's).
#![allow(non_snake_case)]
// Title code calls these through the objects, passing pointers the real API
// would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use super::xasync::{E_INVALIDARG, E_NOTIMPL};
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleExport, HleModule};
use controls::Mouse;

/// The keyboard-and-mouse layer's bindings, from `controls.ini`.
mod controls;
/// The direct 1:1 mouse camera (`VICTORY_MOUSE_CAMERA`).
#[cfg(windows)]
pub mod mousehook;
/// Raw Input mouse counts for the layer (`VICTORY_MOUSE_RAW`).
#[cfg(windows)]
mod rawmouse;
/// Where the player sits for the layer's vehicle keys, and the vehicle
/// camera's auto-centre (`VICTORY_KEYBOARD_DRIVING`,
/// `VICTORY_VEHICLE_AUTO_CENTER`).
pub mod vehicle;
/// The mouse on the title's world map (`VICTORY_MAP_MOUSE`).
#[cfg(windows)]
pub mod mapmouse;
/// Key caps in the title's button prompts (`VICTORY_PROMPTS`).
#[cfg(windows)]
pub mod prompts;
#[cfg(windows)]
use mapmouse::{open as map_open, pressed as map_pressed};

/// No world map hooks off Windows: never open, nothing pressed.
#[cfg(not(windows))]
fn map_open() -> bool {
    false
}

#[cfg(not(windows))]
fn map_pressed(pad: PadState) -> PadState {
    pad
}

/// The documented errors.
pub const DEVICE_DISCONNECTED: HRESULT = 0x838A_0001_u32 as i32;
pub const DEVICE_NOT_FOUND: HRESULT = 0x838A_0002_u32 as i32;
pub const READING_NOT_FOUND: HRESULT = 0x838A_0003_u32 as i32;
pub const REFERENCE_TOO_OLD: HRESULT = 0x838A_0004_u32 as i32;
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;

/// Input kinds (bits) our devices have.
const KEYBOARD_KIND: u32 = 0x10;
const GAMEPAD_KIND: u32 = 0x4_0000;
/// Device status of a connected device: connected, input enabled.
const STATUS_CONNECTED: u32 = 0x3;
const ASYNC_ENUMERATION: u32 = 1;

/// Gamepad buttons; the title maps each bit to one of its pad buttons.
const MENU: u32 = 0x1;
const VIEW: u32 = 0x2;
const A: u32 = 0x4;
const B: u32 = 0x8;
const X: u32 = 0x10;
const Y: u32 = 0x20;
const UP: u32 = 0x40;
const DOWN: u32 = 0x80;
const LEFT: u32 = 0x100;
const RIGHT: u32 = 0x200;
const LEFT_SHOULDER: u32 = 0x400;
const RIGHT_SHOULDER: u32 = 0x800;
const LEFT_STICK: u32 = 0x1000;
const RIGHT_STICK: u32 = 0x2000;

/// Devices: host pad slots, the keyboard's stand-in pad, the keyboard.
const PADS: usize = 4;
const FALLBACK: usize = PADS;
const KEYBOARD: usize = PADS + 1;
const DEVICES: usize = PADS + 2;

/// Readings kept per device for next/previous lookups.
const HISTORY: usize = 256;
const POLL: Duration = Duration::from_millis(8);

/// The keyboard's stand-in gamepad (virtual key, button); README lists it.
/// Sticks: W/A/S/D left, I/J/K/L right; triggers Z and C.
const FALLBACK_BUTTONS: [(u8, u32); 14] = [
    (0x1B, MENU), // Esc
    (0x09, VIEW), // Tab
    (0x0D, A),    // Enter
    (0x08, B),    // Backspace
    (b'X', X),
    (b'Y', Y),
    (0x26, UP), // arrows
    (0x28, DOWN),
    (0x25, LEFT),
    (0x27, RIGHT),
    (b'Q', LEFT_SHOULDER),
    (b'E', RIGHT_SHOULDER),
    (b'F', LEFT_STICK),
    (b'H', RIGHT_STICK),
];

/// A gamepad reading: triggers 0 to 1, sticks -1 to 1 (up positive).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PadState {
    buttons: u32,
    left_trigger: f32,
    right_trigger: f32,
    left_x: f32,
    left_y: f32,
    right_x: f32,
    right_y: f32,
}

/// One key held down: scan code (0xE0xx when extended), character, key.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct KeyState {
    scan_code: u32,
    code_point: u32,
    virtual_key: u8,
    dead_key: bool,
}

const _: () = assert!(size_of::<KeyState>() == 12 && size_of::<PadState>() == 28);

/// Host input, or a fake in tests.
trait Source: Send {
    /// The pad in host slot `slot`, `None` when the slot is empty.
    fn pad(&mut self, slot: usize) -> Option<PadState>;
    /// Keys held down; none while the title's window lacks focus.
    fn keys(&mut self) -> Vec<KeyState>;
    /// Motor speeds: low frequency (left), high frequency (right).
    fn rumble(&mut self, slot: usize, low: u16, high: u16);
    /// The mouse, for the keyboard-and-mouse layer: nothing without it.
    /// `active`: the stand-in pad is there for the title (else a host pad
    /// has it, and the mouse is let go).
    fn mouse(&mut self, _active: bool) -> Mouse {
        Mouse::default()
    }
}

/// The keyboard-and-mouse layer (`VICTORY_KBM_GTA=1`, also `true`, `yes`,
/// `on`); off by default, and then nothing here touches the mouse.
fn kbm() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        let on = std::env::var("VICTORY_KBM_GTA").is_ok_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        });
        if on {
            tracing::info!(
                "keyboard and mouse layer on (VICTORY_KBM_GTA): a left click in the window captures the mouse, F2 or Esc lets it go"
            );
        }
        on
    });
    *ON
}

/// Whether the layer has captured the mouse (clipped to the window, hidden):
/// set by the poll thread, cleared by it or by the window's procedure when
/// the window loses the focus.
#[cfg(windows)]
static CAPTURED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The window lost the focus while captured: the poll thread lets go.
#[cfg(windows)]
static LET_GO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Wheel movement (120 a notch) since the poll thread last looked.
#[cfg(windows)]
static WHEEL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// The stand-in pad: the keyboard-and-mouse layer's (where the player sits,
/// as the poll last read it), or the fixed table's ([`fallback`]) without it.
fn stand_in(keys: &[KeyState], mouse: Mouse) -> PadState {
    if kbm() {
        let at = vehicle::situation();
        // On the open world map the keys move the map, not a vehicle, and
        // the left button does not punch.
        let at = if map_open() {
            vehicle::Situation {
                seat: Some(vehicle::Seat::None),
                cinematic: false,
                unarmed: None,
                ..at
            }
        } else {
            at
        };
        let controls = controls::current();
        let pad = controls.pad_at(keys, mouse, at);
        // `ads_sensitivity`: whether a weapon is aimed on foot, for the
        // mouse look's next counts.
        controls.note_aiming(at, &pad);
        // The map's clicks: short presses of A, B, X, the shoulders, the
        // triggers (nothing while it is closed).
        map_pressed(pad)
    } else {
        fallback(keys)
    }
}

/// Mouse motion (counts) to a right stick: a velocity that decays with a
/// 45 ms half-life, so a flick lasts until the next frames read it and
/// settles to rest (ReVIctory's `MouseLook`).
#[cfg(any(windows, test))]
#[derive(Default)]
struct MouseLook {
    vx: f32,
    vy: f32,
}

#[cfg(any(windows, test))]
impl MouseLook {
    const BASE_SENS: f32 = 0.022;
    const HALF_LIFE_SECS: f32 = 0.045;
    const DEADZONE: f32 = 0.015;

    fn reset(&mut self) {
        self.vx = 0.0;
        self.vy = 0.0;
    }

    fn step(&mut self, dx: i32, dy: i32, dt: Duration, sens: f32, invert_y: bool) -> (f32, f32) {
        let dt_secs = dt.as_secs_f32().clamp(0.001, 0.25);
        let decay = 0.5_f32.powf(dt_secs / Self::HALF_LIFE_SECS);
        let scale = Self::BASE_SENS * sens;
        let y_sign = if invert_y { 1.0 } else { -1.0 };
        self.vx = (self.vx * decay + dx as f32 * scale).clamp(-1.0, 1.0);
        self.vy = (self.vy * decay + dy as f32 * scale * y_sign).clamp(-1.0, 1.0);
        // Only what is left of a decay snaps to rest, so that one count at
        // a low sensitivity is never dropped.
        if dx == 0 && self.vx.abs() < Self::DEADZONE {
            self.vx = 0.0;
        }
        if dy == 0 && self.vy.abs() < Self::DEADZONE {
            self.vy = 0.0;
        }
        (self.vx, self.vy)
    }
}

/// The mouse's five buttons, by press: one pressed while the mouse was not
/// captured (on the window's frame, in another window, the click that
/// captures) counts only once let go and pressed again (ReVIctory's
/// `MouseButtons`).
#[cfg(any(windows, test))]
#[derive(Default)]
struct MouseButtons {
    seeded: bool,
    prev: [bool; 5],
    held: [bool; 5],
}

#[cfg(any(windows, test))]
impl MouseButtons {
    fn reset(&mut self) {
        *self = MouseButtons::default();
    }

    fn update(&mut self, down: [bool; 5], eligible: bool) -> [bool; 5] {
        if !self.seeded {
            self.seeded = true;
            self.prev = down;
            self.held = [false; 5];
            return self.held;
        }
        for ((&is_down, prev), held) in down.iter().zip(&mut self.prev).zip(&mut self.held) {
            if !is_down {
                *held = false;
            } else if !*prev && eligible {
                *held = true;
            }
            *prev = is_down;
        }
        self.held
    }
}

/// The wheel's notches as D-pad presses the title sees: each holds its
/// direction for [`WheelPulse::HOLD`], then lets go for [`WheelPulse::GAP`]
/// before the next. One poll's press (8 ms) could fall between two of the
/// title's reads.
#[cfg(any(windows, test))]
#[derive(Default)]
struct WheelPulse {
    /// Movement not yet a whole notch (120 a notch).
    rest: i32,
    /// Notches waiting, their sign the direction.
    pending: i32,
    /// The press under way (its direction) or the pause after it (0), and
    /// when it ends.
    phase: Option<(i32, Instant)>,
}

#[cfg(any(windows, test))]
impl WheelPulse {
    const HOLD: Duration = Duration::from_millis(50);
    const GAP: Duration = Duration::from_millis(40);
    /// Notches kept waiting at most; a fast spin skips the rest.
    const MOST: i32 = 3;

    /// Adds `delta` (wheel units) and gives the direction pressed now.
    fn step(&mut self, delta: i32, now: Instant) -> i32 {
        let total = self.rest.saturating_add(delta);
        let notches = total / 120;
        self.rest = total % 120;
        if notches != 0 {
            // A notch the other way drops those still waiting.
            if self.pending.signum() == -notches.signum() {
                self.pending = 0;
            }
            self.pending = (self.pending + notches).clamp(-Self::MOST, Self::MOST);
        }
        if let Some((dir, until)) = self.phase {
            if now < until {
                return dir;
            }
            if dir != 0 {
                self.phase = Some((0, until + Self::GAP));
                if now < until + Self::GAP {
                    return 0;
                }
            }
            self.phase = None;
        }
        if self.pending == 0 {
            return 0;
        }
        let dir = self.pending.signum();
        self.pending -= dir;
        self.phase = Some((dir, now + Self::HOLD));
        dir
    }
}

/// `VICTORY_KEYS_DRIVE=1` ([`fallback`]); off by default. With the layer on
/// (`VICTORY_KBM_GTA=1`) the move up / down keys press the triggers where
/// keyboard driving does not know the seat or is off (`controls`).
fn drive_keys() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_KEYS_DRIVE").is_some_and(|v| v == "1"))
}

/// The keys' places (scan codes) that move and drive with
/// `VICTORY_KEYS_DRIVE=1`, whatever layout Wine gives the keyboard: W, A, S
/// and D on a QWERTY keyboard, Z, Q, S and D on an AZERTY one.
const PLACE_UP: u32 = 0x11;
const PLACE_LEFT: u32 = 0x1e;
const PLACE_DOWN: u32 = 0x1f;
const PLACE_RIGHT: u32 = 0x20;
const PLACES: [u32; 4] = [PLACE_UP, PLACE_LEFT, PLACE_DOWN, PLACE_RIGHT];

fn fallback(keys: &[KeyState]) -> PadState {
    pad_of(keys, drive_keys())
}

/// [`fallback`], `drive` saying whether `VICTORY_KEYS_DRIVE=1`.
fn pad_of(keys: &[KeyState], drive: bool) -> PadState {
    // With `VICTORY_KEYS_DRIVE=1` the four places move and drive only: the
    // letters Wine gives them (Z and Q under a French layout) press nothing
    // else.
    let on = |vk: u8| -> f32 {
        if keys.iter().any(|k| k.virtual_key == vk && !(drive && PLACES.contains(&(k.scan_code & 0xff)))) {
            1.0
        } else {
            0.0
        }
    };
    let at = |scan: u32| -> f32 {
        if keys.iter().any(|k| k.scan_code == scan) {
            1.0
        } else {
            0.0
        }
    };
    if drive {
        PadState {
            buttons: FALLBACK_BUTTONS.iter().filter(|(vk, _)| on(*vk) != 0.0).fold(0, |all, (_, bit)| all | bit),
            // The keys that walk drive too: up also presses the right
            // trigger (accelerate), down the left (brake and reverse); on
            // foot they then also fire and aim.
            left_trigger: on(b'Z').max(at(PLACE_DOWN)),
            right_trigger: on(b'C').max(at(PLACE_UP)),
            left_x: at(PLACE_RIGHT) - at(PLACE_LEFT),
            left_y: at(PLACE_UP) - at(PLACE_DOWN),
            right_x: on(b'L') - on(b'J'),
            right_y: on(b'I') - on(b'K'),
        }
    } else {
        PadState {
            buttons: FALLBACK_BUTTONS.iter().filter(|(vk, _)| on(*vk) != 0.0).fold(0, |all, (_, bit)| all | bit),
            left_trigger: on(b'Z'),
            right_trigger: on(b'C'),
            left_x: on(b'D') - on(b'A'),
            left_y: on(b'W') - on(b'S'),
            right_x: on(b'L') - on(b'J'),
            right_y: on(b'I') - on(b'K'),
        }
    }
}

/// Two pads as one: buttons of both, and of each axis and trigger the one
/// pushed further.
fn merged(a: PadState, b: PadState) -> PadState {
    let further = |x: f32, y: f32| if y.abs() > x.abs() { y } else { x };
    PadState {
        buttons: a.buttons | b.buttons,
        left_trigger: further(a.left_trigger, b.left_trigger),
        right_trigger: further(a.right_trigger, b.right_trigger),
        left_x: further(a.left_x, b.left_x),
        left_y: further(a.left_y, b.left_y),
        right_x: further(a.right_x, b.right_x),
        right_y: further(a.right_y, b.right_y),
    }
}

/// Whether the title sees one pad that is always there, fed by the keyboard
/// and by every host pad (on by default; `VICTORY_ONE_PAD=0` shows each host
/// pad as a device of its own, and the stand-in only while there is none).
/// The title keeps to the pad it started with: with the stand-in taken away
/// when a pad was switched on, it showed its controller-disconnected screen
/// until the pad was off again. It also keeps a pad the host lists twice (its
/// own slot and a remapper's) from being two players.
fn one_pad() -> bool {
    std::env::var_os("VICTORY_ONE_PAD").is_none_or(|v| v != "0")
}

#[repr(C)]
struct Table<const N: usize>([*const (); N]);
// SAFETY: function addresses only.
unsafe impl<const N: usize> Sync for Table<N> {}

/// The input object; one per hub.
#[repr(C)]
pub struct Object {
    vtable: &'static Table<22>,
    hub: *const Hub,
}

#[repr(C)]
pub struct Device {
    vtable: &'static Table<21>,
    hub: *const Hub,
    index: usize,
    info: DeviceInfo,
}

/// What a device says about itself. The title reads `id` (+0x20); the rest
/// follows the public layout and is zero where we have nothing to say.
#[repr(C)]
#[derive(Default)]
#[allow(dead_code)] // read by title code
struct DeviceInfo {
    size: u32,
    vendor: u16,
    product: u16,
    revision: u16,
    interface: u8,
    collection: u8,
    usage: [u16; 2],
    versions: [u16; 8],
    id: [u8; 32],
    root_id: [u8; 32],
    family: i32,
    capabilities: u32,
    supported_input: u32,
    rumble_motors: u32,
    /// Counts and optional detail pointers.
    rest: [u64; 26],
}

const _: () = assert!(std::mem::offset_of!(DeviceInfo, id) == 0x20);

fn kind(index: usize) -> u32 {
    if index == KEYBOARD {
        KEYBOARD_KIND
    } else {
        GAMEPAD_KIND
    }
}

impl Device {
    fn new(index: usize) -> Device {
        let mut id = [0; 32];
        id[..7].copy_from_slice(b"victory");
        id[31] = index as u8 + 1;
        let info = DeviceInfo {
            size: size_of::<DeviceInfo>() as u32,
            id,
            root_id: id,
            supported_input: kind(index),
            // Low and high frequency.
            rumble_motors: if index <= FALLBACK { 0x3 } else { 0 },
            ..Default::default()
        };
        Device {
            vtable: &DEVICE,
            hub: std::ptr::null(),
            index,
            info,
        }
    }

    fn hub(&self) -> &'static Hub {
        // SAFETY: set by `Hub::new`; hubs are never freed.
        unsafe { &*self.hub }
    }
}

#[derive(PartialEq)]
enum Value {
    Pad(PadState),
    Keys(Vec<KeyState>),
}

#[repr(C)]
pub struct Reading {
    vtable: &'static Table<25>,
    refs: AtomicU32,
    device: *const Device,
    sequence: u64,
    timestamp: u64,
    value: Value,
}

impl Reading {
    fn kind(&self) -> u32 {
        match self.value {
            Value::Pad(_) => GAMEPAD_KIND,
            Value::Keys(_) => KEYBOARD_KIND,
        }
    }
}

/// A counted reference to a reading.
struct Ref(NonNull<Reading>);

impl Ref {
    fn new(reading: Reading) -> Ref {
        Ref(NonNull::from(Box::leak(Box::new(reading))))
    }

    /// Another reference, for the title.
    fn share(&self) -> *const Reading {
        reading_add_ref(self.0.as_ptr());
        self.0.as_ptr()
    }
}

impl Deref for Ref {
    type Target = Reading;
    fn deref(&self) -> &Reading {
        // SAFETY: we hold a reference, so it is alive.
        unsafe { self.0.as_ref() }
    }
}

impl Drop for Ref {
    fn drop(&mut self) {
        reading_release(self.0.as_ptr());
    }
}

type DeviceCallback = extern "system" fn(u64, *mut c_void, *const Device, u64, u32, u32);

#[derive(Clone, Copy)]
struct Registration {
    token: u64,
    /// One device's address, or 0 for any.
    device: usize,
    kind: u32,
    status: u32,
    context: usize,
    callback: DeviceCallback,
}

impl Registration {
    fn matches(&self, devices: &[Device; DEVICES], index: usize) -> bool {
        kind(index) & self.kind != 0
            && (self.device == 0 || self.device == &devices[index] as *const Device as usize)
    }

    fn event(&self, device: usize, timestamp: u64, current: u32, previous: u32) -> Event {
        Event {
            registration: *self,
            device,
            timestamp,
            current,
            previous,
        }
    }
}

struct Event {
    registration: Registration,
    device: usize,
    timestamp: u64,
    current: u32,
    previous: u32,
}

#[derive(Default)]
struct Slot {
    connected: bool,
    sequence: u64,
    history: VecDeque<Ref>,
}

struct State {
    slots: [Slot; DEVICES],
    callbacks: Vec<Registration>,
    /// Asynchronous enumerations, delivered by the next poll.
    pending: Vec<Event>,
    /// Device callbacks running now: token and thread.
    running: Vec<(u64, ThreadId)>,
}

pub struct Hub {
    object: Object,
    devices: [Device; DEVICES],
    /// Apart from the state: XInput can be slow, and the title reads
    /// readings every frame.
    source: Mutex<Box<dyn Source>>,
    /// The title sees one pad ([`one_pad`]).
    one_pad: bool,
    state: Mutex<State>,
    /// A device callback returned.
    returned: Condvar,
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// SAFETY: the back pointers are set before the hub is shared and never
// change; what changes sits behind the mutex or is atomic.
unsafe impl Send for Hub {}
// SAFETY: as above.
unsafe impl Sync for Hub {}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Microseconds, the clock of every timestamp we hand out.
fn now() -> u64 {
    START.elapsed().as_micros() as u64
}

impl Hub {
    fn new(source: Box<dyn Source>, one_pad: bool) -> &'static Hub {
        let hub = Box::into_raw(Box::new(Hub {
            object: Object {
                vtable: &INPUT,
                hub: std::ptr::null(),
            },
            devices: std::array::from_fn(Device::new),
            source: Mutex::new(source),
            one_pad,
            state: Mutex::new(State {
                slots: Default::default(),
                callbacks: Vec::new(),
                pending: Vec::new(),
                running: Vec::new(),
            }),
            returned: Condvar::new(),
        }));
        // SAFETY: just allocated and never freed; nothing else sees it yet.
        unsafe {
            (*hub).object.hub = hub;
            for device in &mut (*hub).devices {
                device.hub = hub;
            }
            &*hub
        }
    }

    /// A hub over the host's input, polled from now on.
    fn start(source: Box<dyn Source>) -> &'static Hub {
        let hub = Hub::new(source, one_pad());
        hub.poll();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(POLL);
                hub.poll();
            }
        });
        hub
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Reads the host once; device callbacks run on the calling thread.
    fn poll(&self) {
        // Where the player sits, for the layer's vehicle keys: read here,
        // outside our locks (nothing without the layer and its switches).
        vehicle::refresh();
        let (pads, keys, mouse) = {
            let mut source = lock(&self.source);
            let pads: [_; PADS] = std::array::from_fn(|slot| source.pad(slot));
            let keys = source.keys();
            let active = self.one_pad || pads.iter().all(Option::is_none);
            (pads, keys, source.mouse(active))
        };
        let events = self
            .state()
            .poll(&self.devices, self.one_pad, pads, keys, mouse);
        self.deliver(events);
    }

    /// Runs callbacks, never under our lock: they call back into us. One
    /// unregistered since the event was taken does not run, and
    /// `UnregisterCallback` waits for one that runs.
    fn deliver(&self, events: Vec<Event>) {
        let me = std::thread::current().id();
        for e in events {
            let r = e.registration;
            {
                let mut state = self.state();
                if !state.callbacks.iter().any(|c| c.token == r.token) {
                    continue;
                }
                state.running.push((r.token, me));
            }
            (r.callback)(
                r.token,
                r.context as *mut c_void,
                &self.devices[e.device],
                e.timestamp,
                e.current,
                e.previous,
            );
            let mut state = self.state();
            if let Some(i) = state.running.iter().position(|&x| x == (r.token, me)) {
                state.running.swap_remove(i);
            }
            self.returned.notify_all();
        }
    }

    fn index(&self, device: *const Device) -> Option<usize> {
        self.devices.iter().position(|d| std::ptr::eq(d, device))
    }
}

impl State {
    fn poll(
        &mut self,
        devices: &[Device; DEVICES],
        one_pad: bool,
        pads: [Option<PadState>; PADS],
        keys: Vec<KeyState>,
        mouse: Mouse,
    ) -> Vec<Event> {
        let now = now();
        let mut events = std::mem::take(&mut self.pending);
        if one_pad {
            let pad = pads
                .into_iter()
                .flatten()
                .fold(stand_in(&keys, mouse), merged);
            self.update(devices, FALLBACK, Some(Value::Pad(pad)), now, &mut events);
            self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
            return events;
        }
        let any_pad = pads.iter().any(Option::is_some);
        for (slot, pad) in pads.into_iter().enumerate() {
            self.update(devices, slot, pad.map(Value::Pad), now, &mut events);
        }
        let fallback = (!any_pad).then(|| Value::Pad(stand_in(&keys, mouse)));
        self.update(devices, FALLBACK, fallback, now, &mut events);
        self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
        events
    }

    /// Records a device's state: a reading when it changed, callbacks when
    /// the device came or went.
    fn update(
        &mut self,
        devices: &[Device; DEVICES],
        index: usize,
        value: Option<Value>,
        now: u64,
        events: &mut Vec<Event>,
    ) {
        let slot = &mut self.slots[index];
        let was = slot.connected;
        slot.connected = value.is_some();
        if let Some(value) = value
            && (!was || slot.history.back().is_none_or(|r| r.value != value))
        {
            slot.sequence += 1;
            if slot.history.len() == HISTORY {
                slot.history.pop_front();
            }
            slot.history.push_back(Ref::new(Reading {
                vtable: &READING,
                refs: AtomicU32::new(1),
                device: &devices[index],
                sequence: slot.sequence,
                timestamp: now,
                value,
            }));
        }
        if was != slot.connected {
            tracing::info!(device = index, connected = !was, "input device");
            let (current, previous) = if was {
                (0, STATUS_CONNECTED)
            } else {
                (STATUS_CONNECTED, 0)
            };
            events.extend(
                self.callbacks
                    .iter()
                    .filter(|r| r.matches(devices, index) && r.status & STATUS_CONNECTED != 0)
                    .map(|r| r.event(index, now, current, previous)),
            );
        }
    }
}

#[cfg(windows)]
fn host() -> Box<dyn Source> {
    Box::new(host::Host::default())
}

#[cfg(not(windows))]
fn host() -> Box<dyn Source> {
    struct Nothing;
    impl Source for Nothing {
        fn pad(&mut self, _: usize) -> Option<PadState> {
            None
        }
        fn keys(&mut self) -> Vec<KeyState> {
            Vec::new()
        }
        fn rumble(&mut self, _: usize, _: u16, _: u16) {}
    }
    Box::new(Nothing)
}

static HUB: LazyLock<&'static Hub> = LazyLock::new(|| Hub::start(host()));

type This = *const Object;
type Out = *mut *const c_void;

/// The DLL's only export (ordinal 1): the input object, static and shared.
pub extern "system" fn GameInputCreate(out: *mut This) -> HRESULT {
    tracing::info!("GameInputCreate");
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes room for a pointer.
    unsafe { out.write(&HUB.object) };
    S_OK
}

fn hub(this: This) -> &'static Hub {
    // SAFETY: `this` is a hub's object; hubs are never freed.
    unsafe { &*(*this).hub }
}

/// Clears a COM out pointer and returns `hr`.
fn fail(out: Out, hr: HRESULT) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for a pointer.
        unsafe { out.write(std::ptr::null()) };
    }
    hr
}

/// Gives the title a reference to `reading`, or fails as with none.
fn hand(out: Out, reading: Option<&Ref>) -> HRESULT {
    match reading {
        _ if out.is_null() => E_INVALIDARG,
        Some(reading) => {
            // SAFETY: checked non-null; the title passes room for a pointer.
            unsafe { out.write(reading.share().cast()) };
            S_OK
        }
        None => fail(out, READING_NOT_FOUND),
    }
}

extern "system" fn no_interface(_: *const c_void, _iid: *const c_void, out: Out) -> HRESULT {
    tracing::warn!("input QueryInterface not implemented");
    fail(out, E_NOINTERFACE)
}
/// The input object and devices live as long as the process.
extern "system" fn add_ref(_: *const c_void) -> u32 {
    1
}

extern "system" fn timestamp(_: This) -> u64 {
    now()
}

extern "system" fn current_reading(
    this: This,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    let hub = hub(this);
    let state = hub.state();
    let newest = |i: usize| {
        state.slots[i]
            .history
            .back()
            .filter(|r| r.kind() & kind != 0)
    };
    let found = if device.is_null() {
        (0..DEVICES)
            .filter(|&i| state.slots[i].connected)
            .filter_map(newest)
            .max_by_key(|r| r.timestamp)
    } else {
        match hub.index(device) {
            None => return fail(out, E_INVALIDARG),
            Some(i) if !state.slots[i].connected => return fail(out, DEVICE_DISCONNECTED),
            Some(i) => newest(i),
        }
    };
    tracing::trace!(
        kind = format_args!("{kind:#x}"),
        device = ?hub.index(device),
        sequence = found.map(|r| r.sequence),
        "current reading"
    );
    hand(out, found)
}

/// The reading after (`forward`) or before `reference` on its device.
fn relative(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
    forward: bool,
) -> HRESULT {
    if reference.is_null() {
        return fail(out, E_INVALIDARG);
    }
    let hub = hub(this);
    // SAFETY: a reading we handed out and the title still holds.
    let reference = unsafe { &*reference };
    // shortcut: with no device given only the reference's device is walked,
    // not every device's readings in time order; the title walks
    // only keyboard readings (one device) and the current pad's previous one.
    let Some(index) = hub.index(reference.device) else {
        return fail(out, E_INVALIDARG);
    };
    if !device.is_null() && !std::ptr::eq(device, reference.device) {
        return fail(out, E_INVALIDARG);
    }
    let state = hub.state();
    let history = &state.slots[index].history;
    if history
        .front()
        .is_none_or(|oldest| reference.sequence < oldest.sequence)
    {
        return fail(out, REFERENCE_TOO_OLD);
    }
    let wanted = |r: &&Ref| r.kind() & kind != 0;
    let found = if forward {
        history
            .iter()
            .filter(|r| r.sequence > reference.sequence)
            .find(wanted)
    } else {
        history
            .iter()
            .rev()
            .filter(|r| r.sequence < reference.sequence)
            .find(wanted)
    };
    hand(out, found)
}
extern "system" fn next_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, true)
}
extern "system" fn previous_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, false)
}
/// The device's reading at `time`, among those still kept.
extern "system" fn temporal_reading(
    this: This,
    time: u64,
    device: *const Device,
    out: Out,
) -> HRESULT {
    let hub = hub(this);
    let Some(index) = hub.index(device) else {
        return fail(out, E_INVALIDARG);
    };
    let state = hub.state();
    let history = &state.slots[index].history;
    hand(out, history.iter().rev().find(|r| r.timestamp <= time))
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn token(out: *mut u64) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)) };
    }
    S_OK
}

// shortcut: reading callbacks never run; the title registers none
// (it polls).
extern "system" fn register_reading(
    _: This,
    _device: *const c_void,
    _kind: u32,
    _threshold: f32,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    tracing::warn!("input reading callbacks are never called");
    token(out)
}

/// Device callbacks run on our poll thread when a device comes or goes.
/// Enumeration reports the devices already there: blocking on the caller's
/// thread before we return (the title registers holding a lock its callback
/// takes again), asynchronous on the next poll.
extern "system" fn register_device(
    this: This,
    device: *const Device,
    kind: u32,
    status: u32,
    enumeration: u32,
    context: *mut c_void,
    callback: Option<DeviceCallback>,
    out: *mut u64,
) -> HRESULT {
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    let hub = hub(this);
    let registration = Registration {
        token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
        device: device as usize,
        kind,
        status,
        context: context as usize,
        callback,
    };
    let mut found = Vec::new();
    {
        let mut state = hub.state();
        if enumeration != 0 && status & STATUS_CONNECTED != 0 {
            let now = now();
            found = (0..DEVICES)
                .filter(|&i| state.slots[i].connected && registration.matches(&hub.devices, i))
                .map(|i| registration.event(i, now, STATUS_CONNECTED, 0))
                .collect();
        }
        tracing::info!(
            kind = format_args!("{kind:#x}"),
            enumeration,
            devices = found.len(),
            "input device callback"
        );
        state.callbacks.push(registration);
        if enumeration == ASYNC_ENUMERATION {
            state.pending.append(&mut found);
        }
    }
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(registration.token) };
    }
    hub.deliver(found);
    S_OK
}
/// Guide button and keyboard layout callbacks: neither ever changes here.
extern "system" fn register_other(
    _: This,
    _device: *const c_void,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    token(out)
}

fn forget(this: This, token: u64) {
    let mut state = hub(this).state();
    state.callbacks.retain(|r| r.token != token);
    state.pending.retain(|e| e.registration.token != token);
}
extern "system" fn stop_callback(this: This, token: u64) {
    forget(this, token);
}
/// Stops the callback, then waits up to `timeout` µs for a call of it that
/// is running; false on time-out, or from inside that callback (it cannot
/// wait for itself), as documented. Either way it is never called again.
extern "system" fn unregister_callback(this: This, token: u64, timeout: u64) -> bool {
    forget(this, token);
    let hub = hub(this);
    let me = std::thread::current().id();
    let deadline = Instant::now().checked_add(Duration::from_micros(timeout));
    let mut state = hub.state();
    loop {
        let running = state.running.iter().filter(|r| r.0 == token);
        if running.clone().any(|r| r.1 == me) {
            return false;
        }
        if running.count() == 0 {
            return true;
        }
        state = match deadline {
            None => hub.returned.wait(state).unwrap_or_else(PoisonError::into_inner),
            Some(deadline) => {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                let waited = hub.returned.wait_timeout(state, left);
                waited.unwrap_or_else(PoisonError::into_inner).0
            }
        };
    }
}

/// Dispatcher and aggregate device: no title of ours asks for them.
extern "system" fn create_dispatcher(_: This, out: Out) -> HRESULT {
    tracing::warn!("input dispatcher not implemented");
    fail(out, E_NOTIMPL)
}
extern "system" fn create_aggregate(_: This, _kind: u32, out: Out) -> HRESULT {
    tracing::warn!("aggregate input device not implemented");
    fail(out, E_NOTIMPL)
}
extern "system" fn find_by_id(this: This, id: *const [u8; 32], out: Out) -> HRESULT {
    if id.is_null() || out.is_null() {
        return fail(out, E_INVALIDARG);
    }
    // SAFETY: checked non-null; the title passes a device id.
    let id = unsafe { &*id };
    match hub(this).devices.iter().find(|d| d.info.id == *id) {
        Some(device) => {
            // SAFETY: checked non-null.
            unsafe { out.write((device as *const Device).cast()) };
            S_OK
        }
        None => fail(out, DEVICE_NOT_FOUND),
    }
}
/// Lookup by object, platform handle or platform string: our devices have
/// none of these.
extern "system" fn find_device(_: This, _value: *const c_void, out: Out) -> HRESULT {
    fail(out, DEVICE_NOT_FOUND)
}
extern "system" fn enable_oem_device(
    _: This,
    _vendor: u16,
    _product: u16,
    _interface: u8,
    _collection: u8,
) -> HRESULT {
    S_OK
}
extern "system" fn set_focus_policy(_: This, _policy: u32) {}

static INPUT: Table<22> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    timestamp as *const (),           // 0x18
    current_reading as *const (),     // 0x20
    next_reading as *const (),        // 0x28
    previous_reading as *const (),    // 0x30
    temporal_reading as *const (),    // 0x38
    register_reading as *const (),    // 0x40
    register_device as *const (),     // 0x48
    register_other as *const (),      // 0x50 guide button
    register_other as *const (),      // 0x58 keyboard layout
    stop_callback as *const (),       // 0x60
    unregister_callback as *const (), // 0x68
    create_dispatcher as *const (),   // 0x70
    create_aggregate as *const (),    // 0x78
    find_by_id as *const (),          // 0x80
    find_device as *const (),         // 0x88 by object
    find_device as *const (),         // 0x90 by platform handle
    find_device as *const (),         // 0x98 by platform string
    enable_oem_device as *const (),   // 0xa0
    set_focus_policy as *const (),    // 0xa8
]);

extern "system" fn device_info(this: *const Device) -> *const DeviceInfo {
    // SAFETY: one of our devices.
    unsafe { &(*this).info }
}
extern "system" fn device_status(this: *const Device) -> u32 {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    if device.hub().state().slots[device.index].connected {
        STATUS_CONNECTED
    } else {
        0
    }
}
// shortcut: trigger motors are dropped (XInput has none). The host API that
// drives them without a redistributable is Windows.Gaming.Input (WinRT
// `Gamepad.Vibration`), which needs WinRT bindings this crate lacks outside
// diagnostics builds; the title sends trigger levels in slot 0x50.
extern "system" fn set_rumble(this: *const Device, params: *const [f32; 4]) {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    let one_pad = device.hub().one_pad;
    if device.index >= PADS && !(one_pad && device.index == FALLBACK) {
        return;
    }
    let [low, high, ..] = if params.is_null() {
        [0.0; 4]
    } else {
        // SAFETY: checked non-null; four motor levels.
        unsafe { *params }
    };
    let speed = |level: f32| (level.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16;
    let mut source = lock(&device.hub().source);
    if one_pad {
        // The one pad is every host pad.
        for slot in 0..PADS {
            if source.pad(slot).is_some() {
                source.rumble(slot, speed(low), speed(high));
            }
        }
    } else {
        source.rumble(device.index, speed(low), speed(high));
    }
}
extern "system" fn unsupported<const SLOT: usize>(_: *const c_void) -> HRESULT {
    tracing::warn!(
        slot = format_args!("{SLOT:#x}"),
        "input device method not implemented"
    );
    E_NOTIMPL
}

static DEVICE: Table<21> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    device_info as *const (),         // 0x18
    device_status as *const (),       // 0x20
    unsupported::<0x28> as *const (), // battery
    unsupported::<0x30> as *const (), // force feedback
    unsupported::<0x38> as *const (), //
    unsupported::<0x40> as *const (), //
    unsupported::<0x48> as *const (), // haptics
    set_rumble as *const (),          // 0x50
    unsupported::<0x58> as *const (), // input synchronization
    unsupported::<0x60> as *const (), //
    unsupported::<0x68> as *const (), // power off
    unsupported::<0x70> as *const (), // raw device access
    unsupported::<0x78> as *const (), //
    unsupported::<0x80> as *const (), //
    unsupported::<0x88> as *const (), //
    unsupported::<0x90> as *const (), //
    unsupported::<0x98> as *const (), //
    unsupported::<0xa0> as *const (), //
]);

fn reading<'a>(this: *const Reading) -> &'a Reading {
    // SAFETY: a reading we handed out and the title still holds.
    unsafe { &*this }
}
extern "system" fn reading_add_ref(this: *const Reading) -> u32 {
    reading(this).refs.fetch_add(1, Ordering::Relaxed) + 1
}
extern "system" fn reading_release(this: *const Reading) -> u32 {
    let left = reading(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference is gone; `Ref::new` boxed it.
        drop(unsafe { Box::from_raw(this.cast_mut()) });
    }
    left
}
extern "system" fn input_kind(this: *const Reading) -> u32 {
    reading(this).kind()
}
extern "system" fn sequence_number(this: *const Reading, kind: u32) -> u64 {
    let reading = reading(this);
    if reading.kind() & kind != 0 {
        reading.sequence
    } else {
        0
    }
}
extern "system" fn reading_timestamp(this: *const Reading) -> u64 {
    reading(this).timestamp
}
extern "system" fn reading_device(this: *const Reading, out: *mut *const Device) {
    if !out.is_null() {
        // SAFETY: checked non-null; devices need no reference.
        unsafe { out.write(reading(this).device) };
    }
}
extern "system" fn key_count(this: *const Reading) -> u32 {
    match &reading(this).value {
        Value::Keys(keys) => keys.len() as u32,
        Value::Pad(_) => 0,
    }
}
extern "system" fn key_state(this: *const Reading, count: u32, out: *mut KeyState) -> u32 {
    let Value::Keys(keys) = &reading(this).value else {
        return 0;
    };
    if out.is_null() {
        return 0;
    }
    let n = keys.len().min(count as usize);
    // SAFETY: the title passes room for `count` keys.
    unsafe { std::ptr::copy_nonoverlapping(keys.as_ptr(), out, n) };
    n as u32
}
extern "system" fn gamepad_state(this: *const Reading, out: *mut PadState) -> bool {
    match &reading(this).value {
        Value::Pad(state) if !out.is_null() => {
            // SAFETY: checked non-null.
            unsafe { out.write(*state) };
            true
        }
        _ => false,
    }
}
/// Kinds our devices do not have: no count, no state.
extern "system" fn nothing(_: *const c_void) -> usize {
    0
}

static READING: Table<25> = Table([
    no_interface as *const (),      // 0x00
    reading_add_ref as *const (),   // 0x08
    reading_release as *const (),   // 0x10
    input_kind as *const (),        // 0x18
    sequence_number as *const (),   // 0x20
    reading_timestamp as *const (), // 0x28
    reading_device as *const (),    // 0x30
    nothing as *const (),           // 0x38 raw report
    nothing as *const (),           // 0x40 controller axes, buttons, switches
    nothing as *const (),           // 0x48
    nothing as *const (),           // 0x50
    nothing as *const (),           // 0x58
    nothing as *const (),           // 0x60
    nothing as *const (),           // 0x68
    key_count as *const (),         // 0x70
    key_state as *const (),         // 0x78
    nothing as *const (),           // 0x80 mouse
    nothing as *const (),           // 0x88 touch
    nothing as *const (),           // 0x90
    nothing as *const (),           // 0x98 motion
    nothing as *const (),           // 0xa0 arcade stick
    nothing as *const (),           // 0xa8 flight stick
    gamepad_state as *const (),     // 0xb0
    nothing as *const (),           // 0xb8 racing wheel
    nothing as *const (),           // 0xc0 UI navigation
]);

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "gameinput",
        dlls: &["gameinput.dll"],
        // Titles import it by ordinal only.
        exports: vec![HleExport {
            name: "#1",
            address: GameInputCreate as *const () as usize,
        }],
    }
}

/// What the title window's procedure tells the keyboard-and-mouse layer
/// (`crate::modules::lifecycle` calls this first for every message): Raw
/// Input packets and wheel turns while captured, the focus coming (Raw Input
/// is registered on the window's own thread) and going (the mouse is let go
/// at once), and the pointer hidden over the window while captured. `Some`:
/// the message is answered here. Without `VICTORY_KBM_GTA=1`, `None` at once.
#[cfg(windows)]
pub(crate) fn window_message(
    hwnd: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> Option<isize> {
    use std::sync::atomic::AtomicBool;
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;
    /// The pointer was hidden over the window.
    static HIDDEN: AtomicBool = AtomicBool::new(false);
    if !kbm() {
        return None;
    }
    // The open world map takes the mouse's messages (the title still gets
    // them): all of them, or only the wheel with `VICTORY_MAP_MOUSE=wheel`.
    if mapmouse::on_message(hwnd, message, wparam, lparam) {
        return None;
    }
    let let_go = || {
        mapmouse::on_focus_lost();
        if CAPTURED.swap(false, Ordering::AcqRel) {
            LET_GO.store(true, Ordering::Release);
            // SAFETY: a null rectangle lets the pointer go anywhere.
            unsafe { wm::ClipCursor(std::ptr::null()) };
        }
    };
    match message {
        wm::WM_INPUT => rawmouse::input(lparam),
        wm::WM_MOUSEWHEEL => {
            if CAPTURED.load(Ordering::Relaxed) {
                // The high word of `wparam`: signed, 120 a notch.
                let delta = i32::from((wparam >> 16) as u16 as i16);
                WHEEL.fetch_add(delta, Ordering::Relaxed);
            }
        }
        wm::WM_SETFOCUS => {
            rawmouse::ensure(hwnd as isize);
        }
        wm::WM_ACTIVATE if wparam & 0xFFFF != 0 => {
            rawmouse::ensure(hwnd as isize);
        }
        wm::WM_ACTIVATE | wm::WM_KILLFOCUS | wm::WM_DESTROY => let_go(),
        wm::WM_ACTIVATEAPP if wparam == 0 => let_go(),
        wm::WM_SETCURSOR if lparam as u32 & 0xFFFF == wm::HTCLIENT => {
            if CAPTURED.load(Ordering::Relaxed) {
                HIDDEN.store(true, Ordering::Relaxed);
                // SAFETY: on the window's thread; no cursor over its client.
                unsafe { wm::SetCursor(std::ptr::null_mut()) };
                return Some(1);
            }
            if HIDDEN.swap(false, Ordering::Relaxed) {
                // Back to the arrow; the title's procedure may set its own.
                // SAFETY: on the window's thread; the system's arrow.
                unsafe { wm::SetCursor(wm::LoadCursorW(std::ptr::null_mut(), wm::IDC_ARROW)) };
            }
        }
        _ => {}
    }
    None
}

/// Host input: XInput pads, the keyboard while our process has focus.
#[cfg(windows)]
mod host {
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, MAPVK_VK_TO_VSC_EX, MAPVK_VSC_TO_VK_EX, MapVirtualKeyW,
    };
    use windows_sys::Win32::UI::Input::XboxController::{
        XINPUT_GAMEPAD, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK,
        XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT,
        XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_LEFT_THUMB,
        XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_GAMEPAD_RIGHT_THUMB, XINPUT_GAMEPAD_START,
        XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y, XINPUT_STATE, XINPUT_VIBRATION, XInputGetState,
        XInputSetState,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ClipCursor, GetCursorPos, GetForegroundWindow, GetWindowInfo, GetWindowThreadProcessId,
        HTCLIENT, PostMessageW, SetCursorPos, WINDOWINFO, WM_MOUSEMOVE, WM_SETCURSOR,
    };

    use super::controls::{Key, MB_LEFT, MB_MIDDLE, MB_RIGHT, MB_X1, MB_X2};
    use super::*;

    /// The mouse buttons' virtual keys and bits.
    const MOUSE_BUTTONS: [(i32, u32); 5] = [
        (0x01, MB_LEFT),
        (0x02, MB_RIGHT),
        (0x04, MB_MIDDLE),
        (0x05, MB_X1),
        (0x06, MB_X2),
    ];
    const VK_LBUTTON: i32 = 0x01;
    const VK_ESCAPE: i32 = 0x1B;
    const VK_F2: i32 = 0x71;

    /// Asking XInput about an empty slot is slow; look again this often.
    const EMPTY_SLOT_RECHECK: Duration = Duration::from_secs(1);

    const BUTTONS: [(u16, u32); 14] = [
        (XINPUT_GAMEPAD_START, MENU),
        (XINPUT_GAMEPAD_BACK, VIEW),
        (XINPUT_GAMEPAD_A, A),
        (XINPUT_GAMEPAD_B, B),
        (XINPUT_GAMEPAD_X, X),
        (XINPUT_GAMEPAD_Y, Y),
        (XINPUT_GAMEPAD_DPAD_UP, UP),
        (XINPUT_GAMEPAD_DPAD_DOWN, DOWN),
        (XINPUT_GAMEPAD_DPAD_LEFT, LEFT),
        (XINPUT_GAMEPAD_DPAD_RIGHT, RIGHT),
        (XINPUT_GAMEPAD_LEFT_SHOULDER, LEFT_SHOULDER),
        (XINPUT_GAMEPAD_RIGHT_SHOULDER, RIGHT_SHOULDER),
        (XINPUT_GAMEPAD_LEFT_THUMB, LEFT_STICK),
        (XINPUT_GAMEPAD_RIGHT_THUMB, RIGHT_STICK),
    ];

    /// Raw values, no dead zone: titles apply their own.
    pub(super) fn convert(pad: &XINPUT_GAMEPAD) -> PadState {
        let stick = |v: i16| (f32::from(v) / 32767.0).max(-1.0);
        PadState {
            buttons: BUTTONS
                .iter()
                .filter(|(host, _)| pad.wButtons & host != 0)
                .fold(0, |all, (_, bit)| all | bit),
            left_trigger: f32::from(pad.bLeftTrigger) / 255.0,
            right_trigger: f32::from(pad.bRightTrigger) / 255.0,
            left_x: stick(pad.sThumbLX),
            left_y: stick(pad.sThumbLY),
            right_x: stick(pad.sThumbRX),
            right_y: stick(pad.sThumbRY),
        }
    }

    #[derive(Default)]
    pub(super) struct Host {
        empty_until: [Option<Instant>; PADS],
        /// The keyboard-and-mouse layer's mouse (untouched without it).
        mouse: MouseHost,
    }

    /// The layer's mouse on the poll thread: its capture, look and buttons
    /// (ReVIctory's `Host` mouse fields, larp's click that captures).
    #[derive(Default)]
    struct MouseHost {
        captured: bool,
        /// The last captured poll read Raw Input counts (not cursor deltas):
        /// the pointer is where the device left it, not in the middle.
        raw_live: bool,
        /// The client rectangle (screen) the pointer is clipped to.
        clipped: Option<(i32, i32, i32, i32)>,
        /// Captured since the last poll: the pointer goes to the middle once.
        just_captured: bool,
        f2_was_down: bool,
        click_was_down: bool,
        /// Where the cursor path put the pointer last.
        anchor: (i32, i32),
        last_poll: Option<Instant>,
        look: MouseLook,
        buttons: MouseButtons,
        wheel: WheelPulse,
        /// Let go because the world map opened: taken back when it closes
        /// (larp's `MAP_RELEASED`).
        map_released: bool,
    }

    impl Drop for MouseHost {
        fn drop(&mut self) {
            self.unclip();
        }
    }

    impl MouseHost {
        fn clip(&mut self, rect: (i32, i32, i32, i32)) {
            if rect.2 <= rect.0 || rect.3 <= rect.1 || self.clipped == Some(rect) {
                return;
            }
            let r = RECT {
                left: rect.0,
                top: rect.1,
                right: rect.2,
                bottom: rect.3,
            };
            // SAFETY: a rectangle in screen coordinates.
            if unsafe { ClipCursor(&r) } != 0 {
                self.clipped = Some(rect);
            }
        }

        fn unclip(&mut self) {
            if self.clipped.take().is_some() {
                // SAFETY: a null rectangle lets the pointer go anywhere.
                unsafe { ClipCursor(std::ptr::null()) };
            }
        }

        fn capture(&mut self, hwnd: HWND) {
            self.captured = true;
            self.just_captured = true;
            self.look.reset();
            self.last_poll = None;
            self.wheel = WheelPulse::default();
            WHEEL.store(0, Ordering::Relaxed);
            LET_GO.store(false, Ordering::Relaxed);
            rawmouse::begin();
            CAPTURED.store(true, Ordering::Release);
            refresh_cursor(hwnd);
            tracing::info!(
                "mouse captured (VICTORY_KBM_GTA): F2, Esc or leaving the window lets it go"
            );
        }

        /// Lets the mouse go (a no-op when it is not captured but for the
        /// clip, which goes whatever happens).
        fn release(&mut self, hwnd: Option<HWND>, why: &'static str) {
            self.unclip();
            if self.captured {
                self.captured = false;
                rawmouse::end();
                CAPTURED.store(false, Ordering::Release);
                mousehook::clear_motion();
                if let Some(hwnd) = hwnd {
                    // Raw Input left the hidden pointer where the device
                    // moved it: back to the middle, as the cursor path
                    // kept it.
                    if self.raw_live
                        && let Some((left, top, right, bottom)) = client_rect_screen(hwnd)
                    {
                        let _ =
                            recenter_cursor(left + (right - left) / 2, top + (bottom - top) / 2);
                    }
                    refresh_cursor(hwnd);
                }
                tracing::info!(why, "mouse let go (VICTORY_KBM_GTA)");
            }
            self.raw_live = false;
            self.just_captured = false;
            self.look.reset();
            self.last_poll = None;
            self.buttons.reset();
            self.wheel = WheelPulse::default();
            WHEEL.store(0, Ordering::Relaxed);
        }

        /// One poll (ReVIctory's `mouse_pad`, without its overlay).
        fn poll(&mut self, active: bool) -> Mouse {
            // The world map (`VICTORY_MAP_MOUSE`; never open without its
            // hooks): looked at once a poll.
            let on_map = mapmouse::refresh();
            let Some(hwnd) = foreground_window() else {
                self.map_released = false;
                self.release(None, "focus lost");
                return Mouse::default();
            };
            if !active {
                self.map_released = false;
                self.release(Some(hwnd), "a host pad has the stand-in");
                return Mouse::default();
            }
            if LET_GO.swap(false, Ordering::AcqRel) {
                self.release(Some(hwnd), "the window lost the focus");
            }
            // The open map takes the whole mouse (its cursor, clicks, drag
            // and wheel go through `mapmouse`): let go until it closes, then
            // taken back; no click or F2 captures meanwhile.
            if on_map && mapmouse::lets_go() {
                if self.captured {
                    self.release(Some(hwnd), "the world map opened");
                    self.map_released = true;
                }
                self.f2_was_down = key_down(VK_F2);
                self.click_was_down = key_down(VK_LBUTTON);
                // Buttons held now count only once let go and pressed again.
                let _ = self
                    .buttons
                    .update(MOUSE_BUTTONS.map(|(vk, _)| key_down(vk)), false);
                return Mouse::default();
            }
            if std::mem::take(&mut self.map_released) && !self.captured {
                self.capture(hwnd);
            }
            let controls = controls::current();
            // F2 captures and lets go; Esc and the keys bound to the pad's
            // Menu (the pause menu wants a pointer) let go.
            let f2 = key_down(VK_F2);
            if f2 && !self.f2_was_down {
                if self.captured {
                    self.release(Some(hwnd), "F2");
                } else {
                    self.capture(hwnd);
                }
            }
            self.f2_was_down = f2;
            if self.captured && (key_down(VK_ESCAPE) || controls.menu_held(down)) {
                self.release(Some(hwnd), "menu key");
            }
            let Some((c_left, c_top, c_right, c_bottom)) = client_rect_screen(hwnd) else {
                self.release(Some(hwnd), "no client area");
                return Mouse::default();
            };
            let mut pos = POINT::default();
            // SAFETY: room for the point.
            if unsafe { GetCursorPos(&mut pos) } == 0 {
                self.release(Some(hwnd), "no cursor position");
                return Mouse::default();
            }
            let in_client =
                (c_left..c_right).contains(&pos.x) && (c_top..c_bottom).contains(&pos.y);
            // A left click in the window captures the mouse (larp); that
            // click presses nothing (`eligible` below is from before it).
            let eligible = self.captured;
            let click = key_down(VK_LBUTTON);
            // Not in the title's menus: they take no mouse, and a capture
            // would only hide the cursor there.
            if click
                && !self.click_was_down
                && !self.captured
                && in_client
                && !mousehook::title_menu_open()
            {
                self.capture(hwnd);
            }
            self.click_was_down = click;
            let held = self
                .buttons
                .update(MOUSE_BUTTONS.map(|(vk, _)| key_down(vk)), eligible);
            if !self.captured {
                return Mouse::default();
            }

            self.clip((c_left, c_top, c_right, c_bottom));
            let now = Instant::now();
            let dt = self
                .last_poll
                .replace(now)
                .map_or(POLL, |prev| now.saturating_duration_since(prev));
            // Raw Input counts once the sink delivers, cursor deltas until.
            let raw = rawmouse::take();
            let (cx, cy) = (
                c_left + (c_right - c_left) / 2,
                c_top + (c_bottom - c_top) / 2,
            );
            let (dx, dy) = if std::mem::take(&mut self.just_captured) {
                // One warp per capture puts the hidden pointer in the
                // window and gives the cursor path its anchor.
                let Some(anchor) = recenter_cursor(cx, cy) else {
                    self.release(Some(hwnd), "the pointer could not be moved");
                    return Mouse::default();
                };
                self.anchor = anchor;
                raw.unwrap_or((0, 0))
            } else if let Some(counts) = raw {
                counts
            } else {
                let moved = (pos.x - self.anchor.0, pos.y - self.anchor.1);
                if moved != (0, 0) {
                    let Some(anchor) = recenter_cursor(cx, cy) else {
                        self.release(Some(hwnd), "the pointer could not be moved");
                        return Mouse::default();
                    };
                    self.anchor = anchor;
                }
                moved
            };
            self.raw_live = raw.is_some();
            // On the map with `VICTORY_MAP_MOUSE=wheel` the mouse moves
            // nothing (the keys move the map, the wheel zooms).
            let (dx, dy) = if on_map { (0, 0) } else { (dx, dy) };
            if (dx, dy) != (0, 0) {
                // `VICTORY_VEHICLE_AUTO_CENTER=auto` holds the camera for a
                // while after motion.
                vehicle::note_mouse_motion();
            }
            let (mut look_x, mut look_y) =
                self.look
                    .step(dx, dy, dt, controls.look_sensitivity(), controls.invert_y);
            // `VICTORY_MOUSE_CAMERA`: while the title asks for its look
            // camera and no wheel or menu may be up, the counts turn the
            // camera and the right stick rests; otherwise they stay on the
            // stick, and what was banked for the camera is dropped.
            if mousehook::active() {
                mousehook::refresh_radial_wheel_cache();
                if mousehook::camera_live() {
                    mousehook::add_motion(dx, dy);
                    self.look.reset();
                    (look_x, look_y) = (0.0, 0.0);
                } else {
                    mousehook::clear_motion();
                }
            }
            let buttons = MOUSE_BUTTONS
                .iter()
                .zip(held)
                .filter(|(_, on)| *on)
                .fold(0u32, |all, ((_, bit), _)| all | *bit);
            Mouse {
                buttons,
                wheel: self.wheel.step(WHEEL.swap(0, Ordering::AcqRel), now),
                look_x,
                look_y,
            }
        }
    }

    /// Whether a virtual key is down now.
    fn key_down(vk: i32) -> bool {
        // SAFETY: a plain query.
        unsafe { GetAsyncKeyState(vk) < 0 }
    }

    /// Whether a bound key or button is down now.
    fn down(key: Key) -> bool {
        let vk = match key {
            Key::Vk(vk) => i32::from(vk),
            // SAFETY: a plain query.
            Key::Place(scan) => (unsafe { MapVirtualKeyW(scan, MAPVK_VSC_TO_VK_EX) }) as i32,
            Key::Mouse(bit) => MOUSE_BUTTONS
                .iter()
                .find(|(_, b)| *b == bit)
                .map_or(0, |(vk, _)| *vk),
        };
        vk != 0 && key_down(vk)
    }

    /// Has the window's procedure run `WM_SETCURSOR` now, so the pointer
    /// hides or shows without waiting for it to move.
    fn refresh_cursor(hwnd: HWND) {
        let lparam = (HTCLIENT as isize) | ((WM_MOUSEMOVE as isize) << 16);
        // SAFETY: a message posted to our own window.
        unsafe { PostMessageW(hwnd, WM_SETCURSOR, hwnd as usize, lparam) };
    }

    impl Source for Host {
        fn pad(&mut self, slot: usize) -> Option<PadState> {
            if self.empty_until[slot].is_some_and(|until| Instant::now() < until) {
                return None;
            }
            let mut state = XINPUT_STATE::default();
            // SAFETY: room for the state.
            if unsafe { XInputGetState(slot as u32, &mut state) } != 0 {
                self.empty_until[slot] = Some(Instant::now() + EMPTY_SLOT_RECHECK);
                return None;
            }
            self.empty_until[slot] = None;
            // While the cheats' free camera flies (`VICTORY_CHEATS=1`) the
            // title sees the pad at rest.
            #[cfg(target_arch = "x86_64")]
            if crate::title_cheats::pads_withheld() {
                return Some(PadState::default());
            }
            #[allow(unused_mut)]
            let mut pad = convert(&state.Gamepad);
            // The scripted keys (`VICTORY_KEYS`) also press the first
            // pad's buttons, by the stand-in pad's table: with a real pad
            // connected the stand-in is not there, and a title that listens
            // to the pad (the title's start screen) saw nothing.
            #[cfg(feature = "diagnostics")]
            if slot == 0 {
                for vk in scripted() {
                    if let Some(&(_, button)) = super::FALLBACK_BUTTONS.iter().find(|(key, _)| *key == vk) {
                        pad.buttons |= button;
                    }
                }
            }
            Some(pad)
        }

        fn keys(&mut self) -> Vec<KeyState> {
            #[cfg(feature = "diagnostics")]
            let mut down = scripted();
            #[cfg(not(feature = "diagnostics"))]
            let mut down = Vec::new();
            // While the cheats' chord is held (Ctrl and Alt) or their free
            // camera flies (`VICTORY_CHEATS=1`) the title sees no keys, as
            // without focus.
            #[cfg(target_arch = "x86_64")]
            let withheld = crate::title_cheats::keys_withheld();
            #[cfg(not(target_arch = "x86_64"))]
            let withheld = false;
            if focused() && !withheld {
                // Left/right modifier keys only, as devices report them; no
                // mouse buttons (below 0x08).
                let held: Vec<u8> = (0x08..=0xFE_u8)
                    .filter(|vk| !(0x10..=0x12).contains(vk) && !down.contains(vk))
                    // SAFETY: plain queries.
                    .filter(|&vk| unsafe { GetAsyncKeyState(i32::from(vk)) } < 0)
                    .collect();
                down.extend(held);
            }
            down.into_iter()
                .map(|vk| KeyState {
                    // SAFETY: plain query.
                    scan_code: unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX) },
                    virtual_key: vk,
                    // shortcut: no characters (code point 0);
                    // the title reads scan codes and virtual keys only.
                    ..Default::default()
                })
                .collect()
        }

        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            let speeds = XINPUT_VIBRATION {
                wLeftMotorSpeed: low,
                wRightMotorSpeed: high,
            };
            // SAFETY: a valid vibration; an empty slot just fails.
            unsafe { XInputSetState(slot as u32, &speeds) };
        }

        fn mouse(&mut self, active: bool) -> Mouse {
            if !kbm() {
                return Mouse::default();
            }
            self.mouse.poll(active)
        }
    }

    /// Debugging aid: `VICTORY_KEYS=<seconds>:<key>,...` holds each key for
    /// 0.2 s that long after input starts (`<from>-<to>:<key>`: all that
    /// time), with or without focus. A key is a
    /// letter, a digit, or `Enter`, `Esc`, `Tab`, `Back`, `Up`, `Down`,
    /// `Left`, `Right` (the stand-in pad's table maps them to buttons).
    #[cfg(feature = "diagnostics")]
    fn scripted() -> Vec<u8> {
        static SCRIPT: LazyLock<(Instant, Vec<(Duration, Duration, u8)>)> = LazyLock::new(|| {
            let list = std::env::var("VICTORY_KEYS").unwrap_or_default();
            let keys = list.split(',').filter_map(|entry| {
                let (at, key) = entry.split_once(':')?;
                let vk = match key.trim() {
                    "Enter" => 0x0D,
                    "Esc" => 0x1B,
                    "Tab" => 0x09,
                    "Back" => 0x08,
                    "Up" => 0x26,
                    "Down" => 0x28,
                    "Left" => 0x25,
                    "Right" => 0x27,
                    k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
                        k.as_bytes()[0].to_ascii_uppercase()
                    }
                    _ => return None,
                };
                let time = |t: &str| Duration::try_from_secs_f64(t.trim().parse().ok()?).ok();
                let (from, to) = match at.split_once('-') {
                    Some((from, to)) => (time(from)?, time(to)?),
                    None => (time(at)?, time(at)? + Duration::from_millis(200)),
                };
                Some((from, to, vk))
            });
            (Instant::now(), keys.collect())
        });
        let (start, keys) = &*SCRIPT;
        let now = start.elapsed();
        let mut down: Vec<u8> = keys
            .iter()
            .filter(|&&(from, to, _)| (from..to).contains(&now))
            .map(|&(_, _, vk)| vk)
            .collect();
        down.extend(live_keys());
        down
    }

    /// The key of a name as `VICTORY_KEYS` takes it.
    #[cfg(feature = "diagnostics")]
    fn key_code(key: &str) -> Option<u8> {
        Some(match key.trim() {
            "Enter" => 0x0D,
            "Esc" => 0x1B,
            "Tab" => 0x09,
            "Back" => 0x08,
            "Up" => 0x26,
            "Down" => 0x28,
            "Left" => 0x25,
            "Right" => 0x27,
            k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => k.as_bytes()[0].to_ascii_uppercase(),
            _ => return None,
        })
    }

    /// Debugging aid: `VICTORY_KEYS_FILE=<path>`, a file read again whenever
    /// it changes while the title runs. Each line `<key> <seconds>` (keys as
    /// `VICTORY_KEYS` names them; several keys on a line with `+`: `W+L 2`)
    /// holds them that long from the moment the change is read; a line `wait
    /// <seconds>` waits before the next. So a session outside can steer the
    /// title step by step, looking at what it shows in between.
    #[cfg(feature = "diagnostics")]
    fn live_keys() -> Vec<u8> {
        use std::sync::Mutex;
        struct Live {
            path: Option<std::path::PathBuf>,
            stamp: Option<std::time::SystemTime>,
            steps: Vec<(Vec<u8>, Duration)>,
            began: Instant,
        }
        static LIVE: LazyLock<Mutex<Live>> = LazyLock::new(|| {
            Mutex::new(Live {
                path: std::env::var_os("VICTORY_KEYS_FILE").map(Into::into),
                stamp: None,
                steps: Vec::new(),
                began: Instant::now(),
            })
        });
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(path) = live.path.clone() else {
            return Vec::new();
        };
        let stamp = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if stamp.is_some() && stamp != live.stamp {
            live.stamp = stamp;
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            live.steps = text
                .lines()
                .filter_map(|line| {
                    let (keys, secs) = line.trim().rsplit_once(' ')?;
                    let secs = Duration::try_from_secs_f64(secs.trim().parse().ok()?).ok()?;
                    let keys: Vec<u8> = if keys.trim() == "wait" {
                        Vec::new()
                    } else {
                        keys.split('+').map(key_code).collect::<Option<Vec<u8>>>()?
                    };
                    Some((keys, secs))
                })
                .collect();
            live.began = Instant::now();
            tracing::info!(steps = live.steps.len(), "VICTORY_KEYS_FILE read");
        }
        let mut at = live.began.elapsed();
        for (keys, secs) in &live.steps {
            if at < *secs {
                return keys.clone();
            }
            at -= *secs;
        }
        Vec::new()
    }

    /// The foreground window is one of ours (the title's or our fallback).
    fn focused() -> bool {
        let mut process = 0;
        // SAFETY: plain queries; a null window gives process 0.
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
            process == GetCurrentProcessId()
        }
    }

    /// The foreground window if it is one of ours.
    fn foreground_window() -> Option<HWND> {
        let mut process = 0;
        // SAFETY: plain queries; a null window gives process 0.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return None;
            }
            GetWindowThreadProcessId(hwnd, &mut process);
            (process == GetCurrentProcessId()).then_some(hwnd)
        }
    }

    /// Puts the pointer at `(cx, cy)` and reads back where it is (scaling
    /// may round it): `None` when either call fails.
    fn recenter_cursor(cx: i32, cy: i32) -> Option<(i32, i32)> {
        // SAFETY: a plain call.
        if unsafe { SetCursorPos(cx, cy) } == 0 {
            return None;
        }
        let mut settled = POINT::default();
        // SAFETY: room for the point.
        if unsafe { GetCursorPos(&mut settled) } == 0 {
            return None;
        }
        Some((settled.x, settled.y))
    }

    /// The window's client area in screen coordinates; `None` for one under
    /// 64 pixels (minimised).
    fn client_rect_screen(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
        let mut info = WINDOWINFO {
            cbSize: size_of::<WINDOWINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: room for the information, its size set.
        if unsafe { GetWindowInfo(hwnd, &mut info) } == 0 {
            return None;
        }
        let rc = info.rcClient;
        if rc.right - rc.left < 64 || rc.bottom - rc.top < 64 {
            return None;
        }
        Some((rc.left, rc.top, rc.right, rc.bottom))
    }

    #[test]
    fn host_pads_convert_to_console_pads() {
        let pad = XINPUT_GAMEPAD {
            wButtons: XINPUT_GAMEPAD_A | XINPUT_GAMEPAD_START | XINPUT_GAMEPAD_DPAD_LEFT,
            bLeftTrigger: 255,
            sThumbLX: -32768,
            sThumbLY: 32767,
            ..Default::default()
        };
        let state = convert(&pad);
        assert_eq!(state.buttons, A | MENU | LEFT);
        assert_eq!(
            (
                state.left_trigger,
                state.left_x,
                state.left_y,
                state.right_x
            ),
            (1.0, -1.0, 1.0, 0.0)
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::HleResolver;
    use crate::HostPolicy;
    use victory_loader::Provenance;
    use victory_pe::ImportSymbol;

    #[test]
    fn drive_keys_follow_the_places_whatever_the_layout() {
        let key = |vk: u8, scan: u32| KeyState { scan_code: scan, virtual_key: vk, ..Default::default() };
        // Wine with a French layout: the key at W's place is Z, at A's Q.
        let gas = pad_of(&[key(b'Z', 0x11)], true);
        assert_eq!((gas.right_trigger, gas.left_trigger, gas.left_y), (1.0, 0.0, 1.0));
        let left = pad_of(&[key(b'Q', 0x1e)], true);
        assert_eq!((left.left_x, left.buttons & LEFT_SHOULDER), (-1.0, 0));
        // QWERTY: the same places.
        let brake = pad_of(&[key(b'S', 0x1f)], true);
        assert_eq!((brake.left_trigger, brake.right_trigger, brake.left_y), (1.0, 0.0, -1.0));
        assert_eq!(pad_of(&[key(b'W', 0x11)], true).right_trigger, 1.0);
        // C and the Z key away from W's place still press the triggers.
        assert_eq!(pad_of(&[key(b'C', 0x2e)], true).right_trigger, 1.0);
        assert_eq!(pad_of(&[key(b'Z', 0x2c)], true).left_trigger, 1.0);
        // Without the switch: as before, by letters.
        let off = pad_of(&[key(b'Z', 0x11)], false);
        assert_eq!((off.left_trigger, off.right_trigger, off.left_y), (1.0, 0.0, 0.0));
        assert_eq!(pad_of(&[key(b'Q', 0x1e)], false).buttons & LEFT_SHOULDER, LEFT_SHOULDER);
    }

    #[derive(Default)]
    struct FakeHost {
        pads: [Option<PadState>; PADS],
        keys: Vec<KeyState>,
        rumble: Vec<(usize, u16, u16)>,
    }

    struct Fake(Arc<Mutex<FakeHost>>);

    impl Source for Fake {
        fn pad(&mut self, slot: usize) -> Option<PadState> {
            self.0.lock().unwrap().pads[slot]
        }
        fn keys(&mut self) -> Vec<KeyState> {
            self.0.lock().unwrap().keys.clone()
        }
        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            self.0.lock().unwrap().rumble.push((slot, low, high));
        }
    }

    fn fake() -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        fake_with(false)
    }

    fn fake_with(one_pad: bool) -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        let host = Arc::new(Mutex::new(FakeHost::default()));
        let hub = Hub::new(Box::new(Fake(Arc::clone(&host))), one_pad);
        hub.poll();
        (hub, host)
    }

    fn key(virtual_key: u8) -> KeyState {
        KeyState {
            scan_code: u32::from(virtual_key) + 0x100,
            virtual_key,
            ..Default::default()
        }
    }

    fn slot<F: Copy, T>(object: *const T, offset: usize) -> F {
        // SAFETY: our objects start with their table, which has the slot.
        let f = unsafe { *(*(object as *const *const *const ())).add(offset / 8) };
        // SAFETY: the caller names the slot's signature.
        unsafe { std::mem::transmute_copy(&f) }
    }

    /// Device callbacks seen: device index, current and previous status.
    type Log = Mutex<Vec<(usize, u32, u32)>>;

    extern "system" fn record(
        _token: u64,
        context: *mut c_void,
        device: *const Device,
        _timestamp: u64,
        current: u32,
        previous: u32,
    ) {
        // SAFETY: the test passes its log and one of the hub's devices.
        let (log, index) = unsafe { (&*(context as *const Log), (*device).index) };
        log.lock().unwrap().push((index, current, previous));
    }

    fn register(hub: &Hub, kind: u32, enumeration: u32, log: &Log) -> u64 {
        type Register = extern "system" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let mut token = 0;
        let context = log as *const Log as *mut c_void;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let hr = register(
            &hub.object,
            std::ptr::null(),
            kind,
            1,
            enumeration,
            context,
            Some(record),
            &mut token,
        );
        assert_eq!(hr, S_OK);
        assert_ne!(token, 0);
        token
    }

    fn result(hr: HRESULT, out: *const c_void) -> Result<*const Reading, HRESULT> {
        if hr == S_OK {
            Ok(out.cast())
        } else {
            assert!(out.is_null());
            Err(hr)
        }
    }

    fn current(hub: &Hub, kind: u32, device: usize) -> Result<*const Reading, HRESULT> {
        type Current = extern "system" fn(This, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let hr = slot::<Current, _>(&hub.object, 0x20)(
            &hub.object,
            kind,
            &hub.devices[device],
            &mut out,
        );
        result(hr, out)
    }

    fn walk(hub: &Hub, offset: usize, from: *const Reading) -> Result<*const Reading, HRESULT> {
        type Walk = extern "system" fn(This, *const Reading, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let device = reading(from).device;
        let hr =
            slot::<Walk, _>(&hub.object, offset)(&hub.object, from, GAMEPAD_KIND, device, &mut out);
        result(hr, out)
    }

    fn pad(reading: *const Reading) -> PadState {
        let mut state = PadState::default();
        let get =
            slot::<extern "system" fn(*const Reading, *mut PadState) -> bool, _>(reading, 0xb0);
        assert!(get(reading, &mut state));
        state
    }

    fn stamp(reading: *const Reading) -> (u64, u64) {
        let time = slot::<extern "system" fn(*const Reading) -> u64, _>(reading, 0x28);
        let sequence = slot::<extern "system" fn(*const Reading, u32) -> u64, _>(reading, 0x20);
        (time(reading), sequence(reading, GAMEPAD_KIND))
    }

    fn release(reading: *const Reading) {
        slot::<extern "system" fn(*const Reading) -> u32, _>(reading, 0x10)(reading);
    }

    #[test]
    fn ordinal_one_resolves_to_create() {
        let r = HleResolver::new(HostPolicy::none());
        assert_eq!(
            r.classify("GameInput.dll", &ImportSymbol::Ordinal(1)),
            Some(Provenance::Hle)
        );
        assert_eq!(r.classify("GameInput.dll", &ImportSymbol::Ordinal(2)), None);
    }

    #[test]
    fn pads_connect_report_and_disconnect() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        // Blocking enumeration ran before registration returned: with no
        // host pad the keyboard's stand-in is the only one.
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        host.lock().unwrap().pads[1] = Some(PadState {
            buttons: A,
            left_x: 0.5,
            ..Default::default()
        });
        hub.poll();
        assert_eq!(
            log.lock().unwrap()[1..],
            [(1, STATUS_CONNECTED, 0), (FALLBACK, 0, STATUS_CONNECTED)]
        );

        let first = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(pad(first).buttons, A);
        assert_eq!(pad(first).left_x, 0.5);
        // No change, no new reading.
        hub.poll();
        let again = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(again, first);
        release(again);

        std::thread::sleep(Duration::from_millis(2));
        host.lock().unwrap().pads[1].as_mut().unwrap().buttons = B;
        hub.poll();
        let second = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(pad(second).buttons, B);
        let (t1, s1) = stamp(first);
        let (t2, s2) = stamp(second);
        assert!(t2 > t1 && s2 == s1 + 1);
        assert!(t2 <= now());

        // The title's edge check: previous of current, and back again.
        assert_eq!(walk(hub, 0x30, second), Ok(first));
        assert_eq!(walk(hub, 0x28, first), Ok(second));
        assert_eq!(walk(hub, 0x28, second), Err(READING_NOT_FOUND));
        assert_eq!(walk(hub, 0x30, first), Err(READING_NOT_FOUND));
        for r in [first, first, second, second] {
            release(r);
        }

        host.lock().unwrap().pads[1] = None;
        hub.poll();
        assert_eq!(
            log.lock().unwrap()[3..],
            [(1, 0, STATUS_CONNECTED), (FALLBACK, STATUS_CONNECTED, 0)]
        );
        assert_eq!(current(hub, GAMEPAD_KIND, 1), Err(DEVICE_DISCONNECTED));
        // The stand-in is back, at rest.
        let rest = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(rest), PadState::default());
        release(rest);
    }

    #[test]
    fn keys_feed_the_keyboard_and_the_stand_in_pad() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, KEYBOARD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(KEYBOARD, STATUS_CONNECTED, 0)]);

        let keys = vec![key(b'W'), key(0x0D), key(b'L'), key(b'C')];
        host.lock().unwrap().keys = keys.clone();
        hub.poll();
        let r = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
        let count = slot::<extern "system" fn(*const Reading) -> u32, _>(r, 0x70);
        let state =
            slot::<extern "system" fn(*const Reading, u32, *mut KeyState) -> u32, _>(r, 0x78);
        assert_eq!(count(r), 4);
        let mut got = [KeyState::default(); 8];
        assert_eq!(state(r, 8, got.as_mut_ptr()), 4);
        assert_eq!(got[..4], keys[..]);
        release(r);

        let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(
            pad(r),
            PadState {
                buttons: A,
                left_y: 1.0,
                right_x: 1.0,
                right_trigger: 1.0,
                ..Default::default()
            }
        );
        release(r);
        // A keyboard reading is no gamepad reading.
        assert_eq!(current(hub, GAMEPAD_KIND, KEYBOARD), Err(READING_NOT_FOUND));
    }

    #[test]
    fn a_host_pad_feeds_the_one_pad_which_never_goes() {
        let (hub, host) = fake_with(true);
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);
        let pad = |hub: &Hub| match &hub.state().slots[FALLBACK].history.back().unwrap().value {
            Value::Pad(p) => *p,
            Value::Keys(_) => unreachable!(),
        };
        host.lock().unwrap().keys = vec![key(b'D')];
        hub.poll();
        assert_eq!(pad(hub).left_x, 1.0);
        // A pad is switched on, in any slot: its input arrives, beside the
        // keyboard's, and no device comes or goes.
        host.lock().unwrap().pads[2] = Some(PadState { buttons: A, left_y: -0.5, ..Default::default() });
        hub.poll();
        let p = pad(hub);
        assert_eq!((p.buttons, p.left_x, p.left_y), (A, 1.0, -0.5));
        let device: *const Device = &hub.devices[FALLBACK];
        set_rumble(device, &[1.0, 0.0, 0.0, 0.0]);
        assert_eq!(host.lock().unwrap().rumble, [(2, u16::MAX, 0)]);
        // And off again.
        host.lock().unwrap().pads[2] = None;
        host.lock().unwrap().keys.clear();
        hub.poll();
        assert_eq!(pad(hub), PadState::default());
        assert_eq!(log.lock().unwrap().len(), 1);
        assert!(!hub.state().slots[2].connected);
    }

    #[test]
    fn async_enumeration_waits_for_the_poll_and_unregistering_stops_callbacks() {
        let (hub, host) = fake();
        let log = Log::default();
        let token = register(hub, GAMEPAD_KIND, ASYNC_ENUMERATION, &log);
        assert!(log.lock().unwrap().is_empty());
        hub.poll();
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(unregister(&hub.object, token, 5000));
        host.lock().unwrap().pads[0] = Some(PadState::default());
        hub.poll();
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn unregistering_waits_for_a_running_callback() {
        use std::sync::atomic::AtomicBool;
        static INSIDE: AtomicBool = AtomicBool::new(false);
        static LEAVE: AtomicBool = AtomicBool::new(false);
        static FROM_INSIDE: AtomicU32 = AtomicU32::new(0);
        extern "system" fn slow(
            token: u64,
            context: *mut c_void,
            _: *const Device,
            _: u64,
            _: u32,
            _: u32,
        ) {
            // From inside its own callback, unregistering fails at once.
            let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(context, 0x68);
            if !unregister(context.cast(), token, 0) {
                FROM_INSIDE.fetch_add(1, Ordering::SeqCst);
            }
            INSIDE.store(true, Ordering::SeqCst);
            while !LEAVE.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let (hub, host) = fake();
        type Register = extern "system" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let mut token = 0;
        let context = (&raw const hub.object).cast_mut().cast();
        assert_eq!(
            register(&hub.object, std::ptr::null(), GAMEPAD_KIND, 1, 0, context, Some(slow), &mut token),
            S_OK
        );
        host.lock().unwrap().pads[1] = Some(PadState::default());
        let poller = std::thread::spawn(|| hub.poll());
        while !INSIDE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(!unregister(&hub.object, token, 5000), "times out while it runs");
        let leave = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            LEAVE.store(true, Ordering::SeqCst);
        });
        let start = Instant::now();
        assert!(unregister(&hub.object, token, u64::MAX), "waits for it");
        assert!(start.elapsed() >= Duration::from_millis(40));
        assert_eq!(FROM_INSIDE.load(Ordering::SeqCst), 1);
        poller.join().unwrap();
        leave.join().unwrap();
    }

    #[test]
    fn devices_are_found_by_id_and_rumble_reaches_the_host() {
        let (hub, host) = fake();
        host.lock().unwrap().pads[2] = Some(PadState::default());
        hub.poll();
        let device = &hub.devices[2] as *const Device;
        let info = slot::<extern "system" fn(*const Device) -> *const u8, _>(device, 0x18);
        // SAFETY: the info has the id at +0x20.
        let id = unsafe { *(info(device).add(0x20) as *const [u8; 32]) };
        assert_ne!(id, [0; 32]);

        type Find = extern "system" fn(This, *const [u8; 32], Out) -> HRESULT;
        let find = slot::<Find, _>(&hub.object, 0x80);
        let mut out = std::ptr::null();
        assert_eq!(find(&hub.object, &id, &mut out), S_OK);
        assert_eq!(out, device.cast());
        assert_eq!(find(&hub.object, &[1; 32], &mut out), DEVICE_NOT_FOUND);
        assert!(out.is_null());

        type Rumble = extern "system" fn(*const Device, *const [f32; 4]);
        let rumble = slot::<Rumble, _>(device, 0x50);
        rumble(device, &[0.5, 1.0, 1.0, 1.0]);
        rumble(&hub.devices[FALLBACK], &[1.0; 4]);
        rumble(device, std::ptr::null());
        assert_eq!(host.lock().unwrap().rumble, [(2, 32767, 65535), (2, 0, 0)]);
    }

    #[test]
    fn without_the_layer_the_mouse_changes_nothing() {
        // The layer is off in tests: the stand-in is the fixed table's,
        // whatever the mouse would say.
        let keys = [key(b'W'), key(0x0D)];
        let mouse = Mouse {
            buttons: controls::MB_LEFT,
            wheel: 1,
            look_x: 1.0,
            look_y: -1.0,
        };
        assert!(!kbm());
        assert_eq!(stand_in(&keys, mouse), fallback(&keys));
    }

    #[test]
    fn mouse_look_smooths_counts_into_a_stick_and_settles() {
        let mut look = MouseLook::default();
        let poll = Duration::from_millis(8);
        let (x, y) = look.step(10, -10, poll, 1.0, false);
        // Right is right; the mouse pushed away (up) is the stick up.
        assert!(x > 0.2 && y > 0.2, "{x} {y}");
        let (x2, _) = look.step(0, 0, poll, 1.0, false);
        assert!(x2 < x && x2 > 0.0);
        let (_, inverted) = MouseLook::default().step(0, -10, poll, 1.0, true);
        assert!(inverted < 0.0);
        for _ in 0..100 {
            look.step(0, 0, poll, 1.0, false);
        }
        assert_eq!(look.step(0, 0, poll, 1.0, false), (0.0, 0.0));
        assert_eq!(MouseLook::default().step(1000, 0, poll, 1.0, false).0, 1.0);
    }

    #[test]
    fn a_mouse_button_counts_from_a_press_while_captured() {
        const LEFT_ONLY: [bool; 5] = [true, false, false, false, false];
        const BOTH: [bool; 5] = [true, true, false, false, false];
        const RIGHT_ONLY: [bool; 5] = [false, true, false, false, false];
        // Held when first seen: not a press.
        assert_eq!(MouseButtons::default().update(LEFT_ONLY, true), [false; 5]);
        // Pressed while not captured (the click that captures): nothing
        // until let go and pressed again.
        let mut b = MouseButtons::default();
        b.update([false; 5], false);
        assert_eq!(b.update(LEFT_ONLY, false), [false; 5]);
        assert_eq!(b.update(LEFT_ONLY, true), [false; 5]);
        b.update([false; 5], true);
        assert_eq!(b.update(BOTH, true), BOTH);
        assert_eq!(b.update(RIGHT_ONLY, true), RIGHT_ONLY);
    }

    #[test]
    fn wheel_notches_hold_the_d_pad_long_enough_to_be_seen() {
        let t = Instant::now();
        let ms = |n: u64| t + Duration::from_millis(n);
        let mut w = WheelPulse::default();
        assert_eq!(w.step(240, t), 1);
        assert_eq!(w.step(0, ms(49)), 1);
        assert_eq!(w.step(0, ms(50)), 0);
        assert_eq!(w.step(0, ms(89)), 0);
        assert_eq!(w.step(0, ms(90)), 1);
        assert_eq!(w.step(0, ms(140)), 0);
        assert_eq!(w.step(0, ms(200)), 0);
        // Half notches add up; the other way is -1.
        assert_eq!(w.step(60, ms(300)), 0);
        assert_eq!(w.step(60, ms(310)), 1);
        assert_eq!(w.step(-120, ms(400)), -1);
        // A turn the other way drops the notches waiting.
        let mut w = WheelPulse::default();
        assert_eq!(w.step(360, t), 1);
        assert_eq!(w.step(-120, ms(10)), 1);
        assert_eq!(w.step(0, ms(100)), -1);
        assert_eq!(w.step(0, ms(200)), 0);
        // A fast spin keeps three at most.
        let mut w = WheelPulse::default();
        assert_eq!(w.step(120 * 10, t), 1);
        assert_eq!(w.pending, 2);
    }
}
