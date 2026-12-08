//! The keyboard-and-mouse layer's bindings (`VICTORY_KBM_GTA=1`): which keys
//! and mouse buttons press which buttons of the stand-in pad, read once from
//! a `controls.ini` in larp's format, and the pad they make.
//!
//! The file: `%LOCALAPPDATA%\victory\controls.ini`, or the path
//! `VICTORY_CONTROLS_INI` names. Plain `key = value` lines, `;` or `#`
//! comments (also after a value), `[section]` headers ignored, UTF-8 (with
//! or without its byte order mark) or UTF-16 by its byte order mark. The
//! names are larp's (`docs/controls.example.ini`): `move_up`, `sprint`,
//! `jump`, `enter_vehicle`, `weapon_wheel`, `cover`, `aim_key`, `shoot_key`,
//! the D-pad's four, the vehicle keys (`handbrake`, `horn`, `radio_wheel`,
//! `headlights`, `flight_*`), `profile`, `sensitivity`, `invert_y`,
//! `wheel_invert`, `keyboard_driving`, `vehicle_auto_center` and the others
//! in [`SLOTS`], with the aliases larp also reads. A value is
//! one or more keys separated by commas, or `none`. A missing file is larp's
//! Classic PC profile; a binding the file leaves out keeps the profile's
//! keys (Classic PC, or larp's built-in Modern PC with `profile = modern`).
//! A key we do not know is ignored, a value that does not read is skipped,
//! each with a log line.
//!
//! One difference from larp: a letter or a digit names a key by its place
//! on a US QWERTY keyboard (its scan code), not by the letter the layout
//! gives it, as `VICTORY_KEYS_DRIVE` does: under Wine with a French layout
//! `W` is still the key above `S`. Other keys (`SPACE`, `SHIFT`, `F2`,
//! `0x..` virtual key codes, ...) are virtual keys, as in larp.
//!
//! Ported from gamingwithhomie/larp (GPL-3.0-or-later):
//! `crates/larp-hle/src/modules/gameinput/mouse.rs` at 37fa8a2b (`parse_vk`,
//! `build_bindings`, `CLASSIC_PRESET`, `eval_buttons`,
//! `apply_driving_overrides`, `apply_flight_overrides`, `decode_controls`)
//! and `docs/controls.example.ini`.
//!
//! Where the player sits ([`super::vehicle`]) changes the pad: at the wheel
//! with keyboard driving (`keyboard_driving`, on in Classic PC) the keys bound
//! to `move_up` / `move_down` are the right / left triggers (gas, brake),
//! Shift / Ctrl lean (the left stick up / down), `handbrake` is A, `horn` the
//! left stick's press, `radio_wheel` D-pad left, `headlights` X, the left
//! button RB (the right one nothing); each of those keys does only that
//! there. In the cinematic camera the handbrake key and the mouse's buttons
//! do what they do on foot (its prompts want them). In the pilot's seat the
//! `flight_*` keys fly (larp's aircraft scheme). Where the seat is not read
//! and `VICTORY_KEYS_DRIVE=1`, the move up / down keys also press the right /
//! left triggers everywhere, as the fixed table does.
//!
//! larp's extras on foot (`ab2b8f9c`, larp #1207): `walk` (G in Classic
//! PC, none in Modern PC) held shortens the left stick to `walk_scale` (0.4,
//! 0.1 to 0.95; `VICTORY_WALK_SCALE` wins over the file), its direction
//! kept, out of the driver's and the pilot's seats; `lmb_melee` (0 by
//! default; `VICTORY_LMB_MELEE`) makes the left button also press X (melee)
//! on foot when the player is known to hold no weapon; `ads_sensitivity`
//! (1.0 by default, 0.1 to 2.0; `VICTORY_ADS_SENS`) multiplies the mouse
//! look, on the stick and through the 1:1 camera hook, while a weapon is
//! aimed on foot (the left trigger held). The weapon is read by
//! [`super::vehicle`] only when one of the last two is asked for.
//!
//! Left out: profiles written back to the file, puzzle drag, the
//! right-stick mouse hold, flying with the mouse, larp's `LARP_WALK_KEY`,
//! its F5 (on-foot keys in a vehicle) and F8 (auto-centre mode) keys.

use std::sync::atomic::{AtomicBool, Ordering};

use super::vehicle::{AutoCenter, Seat, Situation};
use super::{
    A, B, DOWN, KeyState, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

/// Mouse buttons, as [`Mouse::buttons`] holds them.
pub(super) const MB_LEFT: u32 = 1 << 0;
pub(super) const MB_RIGHT: u32 = 1 << 1;
pub(super) const MB_MIDDLE: u32 = 1 << 2;
pub(super) const MB_X1: u32 = 1 << 3;
pub(super) const MB_X2: u32 = 1 << 4;

/// The mouse look sensitivity larp accepts.
const MIN_SENS: f32 = 0.05;
const MAX_SENS: f32 = 10.0;

/// larp's `walk_scale`: its default and the range it is clamped to.
const DEFAULT_WALK_SCALE: f32 = 0.4;
const WALK_SCALES: (f32, f32) = (0.1, 0.95);
/// larp's `ads_sensitivity` range (1.0: no change).
const ADS_SENS: (f32, f32) = (0.1, 2.0);

/// A weapon is aimed on foot (the stand-in pad's last poll,
/// [`Controls::note_aiming`]): the mouse look is then multiplied by
/// `ads_sensitivity`.
static ARMED_AIMING: AtomicBool = AtomicBool::new(false);

/// What the mouse gives the stand-in pad on one poll.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Mouse {
    /// `MB_*` bits held (only while the mouse is captured).
    pub(super) buttons: u32,
    /// The wheel's D-pad press this poll: 1 away from the player, -1
    /// towards, 0 none (see `WheelPulse`).
    pub(super) wheel: i32,
    /// The right stick the mouse's motion turns (-1 to 1, up positive),
    /// zero while the 1:1 camera hook takes the motion.
    pub(super) look_x: f32,
    pub(super) look_y: f32,
}

/// A key or button a binding names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Key {
    /// A virtual key; `0x10`-`0x12` (Shift, Ctrl, Alt) match either side.
    Vk(u8),
    /// A key by its scan code: letters and digits, by their US QWERTY place.
    Place(u32),
    /// A mouse button (`MB_*`).
    Mouse(u32),
}

/// A control of the pad, as the title's button prompts picture them
/// ([`Controls::prompt_keys`], `prompts`).
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PadControl {
    A,
    B,
    X,
    Y,
    LeftShoulder,
    RightShoulder,
    LeftTrigger,
    RightTrigger,
    LeftStick,
    RightStick,
    Menu,
    View,
    Up,
    Down,
    Left,
    Right,
    LeftStickUp,
    LeftStickDown,
    LeftStickLeft,
    LeftStickRight,
    RightStickUp,
    RightStickDown,
    RightStickLeft,
    RightStickRight,
}

/// What a binding presses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Button(u32),
    /// Both sticks pressed together (larp's Focus / Special).
    Focus,
    LeftTrigger,
    RightTrigger,
    MoveUp,
    MoveDown,
    MoveLeft,
    MoveRight,
    /// At the wheel with keyboard driving: A (larp's `handbrake`), the left
    /// stick's press (`horn`), D-pad left (`radio_wheel`), X (`headlights`).
    Handbrake,
    Horn,
    Radio,
    Headlights,
    /// In the pilot's seat (larp's `flight_*`).
    Flight(Flight),
    /// Held: the left stick shortened to `walk_scale`, out of the driver's
    /// and the pilot's seats (larp's `walk`).
    Walk,
}

/// The pilot's-seat keys, on the pad the title's aircraft read (larp): RT /
/// LT throttle, X / B yaw, the left stick pitch and roll, RB fire, the left
/// stick's press the landing gear.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flight {
    ThrottleUp,
    ThrottleDown,
    YawLeft,
    YawRight,
    PitchDown,
    PitchUp,
    RollLeft,
    RollRight,
    Fire,
    Gear,
}

/// What the player's seat makes of the keys on one poll.
#[derive(Clone, Copy, Debug, Default)]
struct Seated {
    /// At the wheel with keyboard driving.
    driving: bool,
    /// ... and the cinematic camera renders.
    cinematic: bool,
    /// In the pilot's seat with flight keys bound.
    flying: bool,
}

impl Target {
    /// Whether this binding acts only in a seat.
    fn seat_only(self) -> bool {
        matches!(
            self,
            Target::Handbrake
                | Target::Horn
                | Target::Radio
                | Target::Headlights
                | Target::Flight(_)
        )
    }

    /// Whether this binding acts now.
    fn acts(self, at: Seated) -> bool {
        match self {
            Target::Handbrake => at.driving && !at.cinematic,
            Target::Horn | Target::Radio | Target::Headlights => at.driving,
            Target::Flight(_) => at.flying,
            _ => true,
        }
    }
}

/// One binding: its name in the file, other names larp reads for it, what
/// it presses, and its keys in larp's two layouts.
struct Slot {
    name: &'static str,
    aliases: &'static [&'static str],
    target: Target,
    modern: &'static str,
    classic: &'static str,
}

const fn slot(
    name: &'static str,
    aliases: &'static [&'static str],
    target: Target,
    modern: &'static str,
    classic: &'static str,
) -> Slot {
    Slot {
        name,
        aliases,
        target,
        modern,
        classic,
    }
}

/// larp's bindings. `modern` is its built-in table (`build_bindings`'
/// defaults), `classic` its Classic PC profile (`CLASSIC_PRESET`), the
/// default. The names follow the pad's buttons, not what the title does
/// with them: `sprint` is A (jump in the title's default scheme), `crouch`
/// the left stick's press (sprint), `reload` B (crouch), `jump` X (melee).
const SLOTS: [Slot; 42] = [
    slot("move_up", &["moveup"], Target::MoveUp, "W", "W"),
    slot("move_down", &["movedown"], Target::MoveDown, "S", "S"),
    slot("move_left", &["moveleft"], Target::MoveLeft, "A", "A"),
    slot("move_right", &["moveright"], Target::MoveRight, "D", "D"),
    slot("sprint", &["a"], Target::Button(A), "SHIFT", "SPACE"),
    slot("confirm", &[], Target::Button(A), "ENTER", "ENTER"),
    slot("jump", &["x"], Target::Button(X), "SPACE", "B"),
    slot("melee", &[], Target::Button(X), "none", "none"),
    slot("reload", &["b"], Target::Button(B), "R", "CTRL"),
    slot("cancel", &[], Target::Button(B), "BACKSPACE", "BACKSPACE"),
    slot("enter_vehicle", &["y"], Target::Button(Y), "F", "F, E"),
    slot("interact", &[], Target::Button(RIGHT), "E", "none"),
    slot(
        "weapon_wheel",
        &["lb"],
        Target::Button(LEFT_SHOULDER),
        "TAB",
        "TAB",
    ),
    slot(
        "cover",
        &["rb"],
        Target::Button(RIGHT_SHOULDER),
        "Q",
        "Q, MOUSE3",
    ),
    slot(
        "crouch",
        &["ls"],
        Target::Button(LEFT_STICK),
        "CTRL",
        "SHIFT",
    ),
    slot(
        "look_behind",
        &["rs"],
        Target::Button(RIGHT_STICK),
        "C",
        "C",
    ),
    slot("focus", &[], Target::Focus, "CAPSLOCK", "CAPSLOCK"),
    slot("walk", &[], Target::Walk, "none", "G"),
    slot("menu", &["start"], Target::Button(MENU), "ESC", "ESC"),
    slot("pause", &[], Target::Button(MENU), "P", "P"),
    slot("map", &[], Target::Button(MENU), "M", "none"),
    slot(
        "view",
        &["back", "select"],
        Target::Button(VIEW),
        "V",
        "V, M",
    ),
    slot("dpad_up", &["dpadup"], Target::Button(UP), "UP", "UP, T"),
    slot(
        "dpad_down",
        &["dpaddown"],
        Target::Button(DOWN),
        "DOWN",
        "DOWN",
    ),
    slot(
        "dpad_left",
        &["dpadleft"],
        Target::Button(LEFT),
        "LEFT",
        "LEFT",
    ),
    slot(
        "dpad_right",
        &["dpadright"],
        Target::Button(RIGHT),
        "RIGHT",
        "RIGHT",
    ),
    slot("aim_key", &["lt"], Target::LeftTrigger, "Z", "Z"),
    slot("shoot_key", &["rt"], Target::RightTrigger, "X", "X"),
    // The vehicle keys: larp's built-in defaults (`modern`) and Classic PC.
    slot("handbrake", &[], Target::Handbrake, "SPACE", "SPACE"),
    slot("horn", &[], Target::Horn, "none", "G"),
    slot("radio_wheel", &[], Target::Radio, "none", "Q"),
    slot("headlights", &[], Target::Headlights, "none", "H"),
    slot(
        "flight_throttle_up",
        &["flightthrottleup"],
        Target::Flight(Flight::ThrottleUp),
        "none",
        "NUMADD",
    ),
    slot(
        "flight_throttle_down",
        &["flightthrottledown"],
        Target::Flight(Flight::ThrottleDown),
        "none",
        "NUMSUBTRACT",
    ),
    slot(
        "flight_yaw_left",
        &["flightyawleft"],
        Target::Flight(Flight::YawLeft),
        "none",
        "Q, NUM7",
    ),
    slot(
        "flight_yaw_right",
        &["flightyawright"],
        Target::Flight(Flight::YawRight),
        "none",
        "E, NUM9",
    ),
    slot(
        "flight_pitch_down",
        &["flightpitchdown"],
        Target::Flight(Flight::PitchDown),
        "none",
        "W, NUM8",
    ),
    slot(
        "flight_pitch_up",
        &["flightpitchup"],
        Target::Flight(Flight::PitchUp),
        "none",
        "S, NUM5",
    ),
    slot(
        "flight_roll_left",
        &["flightrollleft"],
        Target::Flight(Flight::RollLeft),
        "none",
        "A, NUM4",
    ),
    slot(
        "flight_roll_right",
        &["flightrollright"],
        Target::Flight(Flight::RollRight),
        "none",
        "D, NUM6",
    ),
    slot(
        "flight_fire",
        &["flightfire"],
        Target::Flight(Flight::Fire),
        "none",
        "SPACE, NUM0",
    ),
    slot(
        "flight_gear",
        &["flightgear"],
        Target::Flight(Flight::Gear),
        "none",
        "G",
    ),
];

/// Keys larp's `controls.ini` has that this layer does not read: ignored
/// like any unknown key, but said to be larp's.
const LARP_ONLY: [&str; 6] = [
    "enabled",
    "right_stick_mouse",
    "rightstickmouse",
    "stick_drag_range",
    "left_stick_drag",
    "right_stick_drag",
];

/// larp's keys for the pilot's seat all start with this (those not read
/// here, `flight_mouse`, are larp's alone).
const LARP_FLIGHT: &str = "flight_";

/// The layout bindings start from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Profile {
    /// larp's Classic PC (the default; also `custom`).
    Classic,
    /// larp's built-in Modern PC table.
    Modern,
}

/// The bindings and mouse options in force.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Controls {
    pub(super) profile: Profile,
    /// Each slot's keys, in [`SLOTS`]' order.
    keys: Vec<Vec<Key>>,
    /// Mouse look multiplier (`sensitivity`, 0.05 to 10).
    pub(super) sensitivity: f32,
    pub(super) invert_y: bool,
    pub(super) wheel_invert: bool,
    /// Keyboard driving at the wheel (`keyboard_driving`; on in Classic PC,
    /// off in Modern PC; `VICTORY_KEYBOARD_DRIVING` wins over the file).
    pub(super) keyboard_driving: bool,
    /// The vehicle camera's auto-centre (`vehicle_auto_center`;
    /// `VICTORY_VEHICLE_AUTO_CENTER` wins over the file).
    pub(super) auto_center: AutoCenter,
    /// `VICTORY_KEYS_DRIVE=1`: where the seat is not read, or keyboard
    /// driving is off, the move up / down keys also press the right / left
    /// triggers, as the fixed table does.
    pub(super) keys_drive: bool,
    /// The left stick's length while `walk` is held (`walk_scale`, 0.1 to
    /// 0.95; `VICTORY_WALK_SCALE` wins over the file).
    pub(super) walk_scale: f32,
    /// On foot and holding no weapon, the left button also presses X
    /// (`lmb_melee`; `VICTORY_LMB_MELEE` wins over the file).
    pub(super) lmb_melee: bool,
    /// The mouse look multiplier while a weapon is aimed on foot
    /// (`ads_sensitivity`, 0.1 to 2.0; `VICTORY_ADS_SENS` wins over the
    /// file).
    pub(super) ads_sensitivity: f32,
}

impl Default for Controls {
    fn default() -> Self {
        Controls::of(Profile::Classic)
    }
}

/// What reading a file gave: the controls, the lines skipped because their
/// value did not read (warnings), and the keys ignored (unknown or larp's
/// alone).
#[derive(Debug)]
pub(super) struct Parsed {
    pub(super) controls: Controls,
    pub(super) skipped: Vec<String>,
    pub(super) ignored: Vec<String>,
}

/// A `key = value` line's key and value, trimmed and without an inline
/// comment; `None` for blank lines, comments and section headers.
fn entry(line: &str) -> Option<Result<(&str, &str), ()>> {
    let code = line.split([';', '#']).next().unwrap_or("").trim();
    if code.is_empty() || (code.starts_with('[') && code.ends_with(']')) {
        return None;
    }
    Some(
        code.split_once('=')
            .map(|(k, v)| (k.trim(), v.trim()))
            .ok_or(()),
    )
}

/// The slot a file key names, by its name or one of its aliases.
fn slot_of(key: &str) -> Option<usize> {
    SLOTS.iter().position(|s| {
        key.eq_ignore_ascii_case(s.name) || s.aliases.iter().any(|a| key.eq_ignore_ascii_case(a))
    })
}

/// `0`/`1` and larp's other ways of saying it.
fn flag(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// A finite number.
fn number(value: &str) -> Option<f32> {
    value.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

/// `walk_scale` clamped as larp clamps it.
fn walk_scale(v: f32) -> f32 {
    v.clamp(WALK_SCALES.0, WALK_SCALES.1)
}

/// `ads_sensitivity` clamped as larp clamps it.
fn ads_sensitivity(v: f32) -> f32 {
    v.clamp(ADS_SENS.0, ADS_SENS.1)
}

/// The left stick shortened to `scale`, its direction kept (larp's
/// `walk_stick`); at rest it stays at rest.
fn walk_stick(x: f32, y: f32, scale: f32) -> (f32, f32) {
    let len = x.hypot(y);
    if len <= 0.001 {
        return (x, y);
    }
    (x / len * scale, y / len * scale)
}

/// Whether the pad aims a weapon on foot: the seat read says on foot, no
/// wheel or menu may be up, a weapon is known to be held, and the left
/// trigger is down (larp's `ARMED_AIMING`).
fn armed_aiming(at: Situation, pad: &PadState) -> bool {
    at.seat == Some(Seat::None)
        && !at.wheel_open
        && at.unarmed == Some(false)
        && pad.left_trigger > 0.5
}

/// A list of keys (`F, E`), or `none` / `unbound` for none: the keys and
/// the names that did not read. `None` when nothing read and the list was
/// not empty on purpose.
fn keys_of(value: &str) -> (Option<Vec<Key>>, Vec<String>) {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") || value.eq_ignore_ascii_case("unbound") {
        return (Some(Vec::new()), Vec::new());
    }
    let mut keys = Vec::new();
    let mut bad = Vec::new();
    for part in value.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match parse_key(part) {
            Some(key) if !keys.contains(&key) => keys.push(key),
            Some(_) => {}
            None => bad.push(part.to_owned()),
        }
    }
    ((!keys.is_empty()).then_some(keys), bad)
}

/// The scan code of a letter or digit's place on a US QWERTY keyboard.
fn place_of(c: u8) -> Option<u32> {
    const ROWS: [(&[u8], u32); 4] = [
        (b"1234567890", 0x02),
        (b"QWERTYUIOP", 0x10),
        (b"ASDFGHJKL", 0x1E),
        (b"ZXCVBNM", 0x2C),
    ];
    let c = c.to_ascii_uppercase();
    ROWS.iter()
        .find_map(|(row, first)| row.iter().position(|&k| k == c).map(|at| first + at as u32))
}

/// The letter or digit at a scan code's place on a US QWERTY keyboard
/// ([`place_of`] backwards).
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn letter_at(scan: u32) -> Option<u8> {
    (b'0'..=b'9')
        .chain(b'A'..=b'Z')
        .find(|&c| place_of(c) == Some(scan))
}

/// Adds `key` to `keys` unless it is there.
#[cfg_attr(not(windows), allow(dead_code))]
fn push_new(keys: &mut Vec<Key>, key: Key) {
    if !keys.contains(&key) {
        keys.push(key);
    }
}

/// A key's name as larp's `parse_vk` reads it (letters and digits by place,
/// see the module).
pub(super) fn parse_key(name: &str) -> Option<Key> {
    let s = name.trim().to_ascii_uppercase();
    if let [c] = s.as_bytes()
        && c.is_ascii_alphanumeric()
    {
        return place_of(*c).map(Key::Place);
    }
    if let Some(hex) = s.strip_prefix("0X") {
        return u8::from_str_radix(hex, 16)
            .ok()
            .filter(|&vk| vk != 0)
            .map(|vk| match vk {
                0x01 => Key::Mouse(MB_LEFT),
                0x02 => Key::Mouse(MB_RIGHT),
                0x04 => Key::Mouse(MB_MIDDLE),
                0x05 => Key::Mouse(MB_X1),
                0x06 => Key::Mouse(MB_X2),
                vk => Key::Vk(vk),
            });
    }
    let vk = match s.as_str() {
        "MOUSE1" | "LMB" | "LEFTMOUSE" => return Some(Key::Mouse(MB_LEFT)),
        "MOUSE2" | "RMB" | "RIGHTMOUSE" => return Some(Key::Mouse(MB_RIGHT)),
        "MOUSE3" | "MMB" => return Some(Key::Mouse(MB_MIDDLE)),
        "MOUSE4" | "XBUTTON1" => return Some(Key::Mouse(MB_X1)),
        "MOUSE5" | "XBUTTON2" => return Some(Key::Mouse(MB_X2)),
        "SPACE" | "SPACEBAR" => 0x20,
        "SHIFT" => 0x10,
        "LSHIFT" | "LEFT_SHIFT" | "LEFTSHIFT" => 0xA0,
        "RSHIFT" | "RIGHT_SHIFT" | "RIGHTSHIFT" => 0xA1,
        "CTRL" | "CONTROL" => 0x11,
        "LCTRL" | "LCONTROL" | "LEFT_CTRL" | "LEFTCTRL" => 0xA2,
        "RCTRL" | "RCONTROL" | "RIGHT_CTRL" | "RIGHTCTRL" => 0xA3,
        "ALT" | "MENU" => 0x12,
        "LALT" | "LMENU" | "LEFT_ALT" | "LEFTALT" => 0xA4,
        "RALT" | "RMENU" | "RIGHT_ALT" | "RIGHTALT" => 0xA5,
        "TAB" => 0x09,
        "ENTER" | "RETURN" => 0x0D,
        "ESC" | "ESCAPE" => 0x1B,
        "BACKSPACE" | "BACK" => 0x08,
        "UP" | "ARROW_UP" => 0x26,
        "DOWN" | "ARROW_DOWN" => 0x28,
        "LEFT" | "ARROW_LEFT" => 0x25,
        "RIGHT" | "ARROW_RIGHT" => 0x27,
        "CAPSLOCK" | "CAPS" => 0x14,
        "INSERT" | "INS" => 0x2D,
        "DELETE" | "DEL" => 0x2E,
        "HOME" => 0x24,
        "END" => 0x23,
        "PAGEUP" | "PGUP" => 0x21,
        "PAGEDOWN" | "PGDN" => 0x22,
        "NUMMULTIPLY" | "NUMPADMULTIPLY" | "NUM*" => 0x6A,
        "NUMADD" | "NUMPADADD" | "NUMPLUS" | "NUM+" => 0x6B,
        "NUMSUBTRACT" | "NUMPADSUBTRACT" | "NUMMINUS" | "NUM-" => 0x6D,
        "NUMDECIMAL" | "NUMPADDECIMAL" | "NUM." => 0x6E,
        "NUMDIVIDE" | "NUMPADDIVIDE" | "NUM/" => 0x6F,
        "MINUS" | "-" => 0xBD,
        "EQUALS" | "PLUS" | "=" => 0xBB,
        "COMMA" | "," => 0xBC,
        "PERIOD" | "DOT" | "." => 0xBE,
        "SLASH" | "/" => 0xBF,
        "SEMICOLON" => 0xBA,
        "LBRACKET" | "[" => 0xDB,
        "RBRACKET" | "]" => 0xDD,
        "BACKSLASH" | "\\" => 0xDC,
        "GRAVE" | "TILDE" | "`" => 0xC0,
        "QUOTE" | "'" => 0xDE,
        other => {
            // F1-F12, and the numpad's digits (Num0-Num9).
            if let Some(n) = other.strip_prefix('F').and_then(|n| n.parse::<u8>().ok())
                && (1..=12).contains(&n)
            {
                0x6F + n
            } else if let Some(n) = other
                .strip_prefix("NUMPAD")
                .or_else(|| other.strip_prefix("NUM"))
                .and_then(|n| n.parse::<u8>().ok())
                && n <= 9
            {
                0x60 + n
            } else {
                return None;
            }
        }
    };
    Some(Key::Vk(vk))
}

/// The text of a `controls.ini`'s bytes: UTF-16 by its byte order mark,
/// else UTF-8 with what does not read replaced (larp's `decode_controls`).
pub(super) fn decode(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], word: fn([u8; 2]) -> u16| {
        let words = rest.chunks_exact(2).map(|c| word([c[0], c[1]]));
        char::decode_utf16(words)
            .map(|c| c.unwrap_or('\u{FFFD}'))
            .collect()
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Whether `key` is held, among `keys` (the keyboard) and `mouse` (`MB_*`).
fn held(key: Key, keys: &[KeyState], mouse: u32) -> bool {
    match key {
        // The host reports the left and right modifier keys, not the
        // generic ones.
        Key::Vk(0x10) => keys
            .iter()
            .any(|k| matches!(k.virtual_key, 0x10 | 0xA0 | 0xA1)),
        Key::Vk(0x11) => keys
            .iter()
            .any(|k| matches!(k.virtual_key, 0x11 | 0xA2 | 0xA3)),
        Key::Vk(0x12) => keys
            .iter()
            .any(|k| matches!(k.virtual_key, 0x12 | 0xA4 | 0xA5)),
        Key::Vk(vk) => keys.iter().any(|k| k.virtual_key == vk),
        Key::Place(scan) => keys.iter().any(|k| k.scan_code == scan),
        Key::Mouse(bit) => mouse & bit != 0,
    }
}

impl Controls {
    /// A profile's bindings, larp's mouse defaults.
    pub(super) fn of(profile: Profile) -> Controls {
        let keys = SLOTS
            .iter()
            .map(|s| {
                let text = match profile {
                    Profile::Classic => s.classic,
                    Profile::Modern => s.modern,
                };
                keys_of(text).0.unwrap_or_default()
            })
            .collect();
        Controls {
            profile,
            keys,
            sensitivity: 1.0,
            invert_y: false,
            wheel_invert: false,
            keyboard_driving: profile == Profile::Classic,
            auto_center: AutoCenter::On,
            keys_drive: false,
            walk_scale: DEFAULT_WALK_SCALE,
            lmb_melee: false,
            ads_sensitivity: 1.0,
        }
    }

    /// Reads a `controls.ini`'s text (see the module).
    pub(super) fn parse(text: &str) -> Parsed {
        let mut skipped = Vec::new();
        let mut ignored = Vec::new();
        let lines: Vec<(usize, &str)> = text
            .trim_start_matches('\u{FEFF}')
            .lines()
            .enumerate()
            .map(|(i, l)| (i + 1, l))
            .collect();
        // The profile first: the other lines change its bindings.
        let mut profile = Profile::Classic;
        for &(n, line) in &lines {
            if let Some(Ok((key, value))) = entry(line)
                && key.eq_ignore_ascii_case("profile")
            {
                match value.to_ascii_lowercase().as_str() {
                    "classic" | "custom" => profile = Profile::Classic,
                    "modern" | "default" => profile = Profile::Modern,
                    _ => skipped.push(format!(
                        "line {n}: profile `{value}` is not classic, modern or custom; skipped"
                    )),
                }
            }
        }
        let mut controls = Controls::of(profile);
        for &(n, line) in &lines {
            let (key, value) = match entry(line) {
                None => continue,
                Some(Err(())) => {
                    skipped.push(format!("line {n}: not a `key = value` line; skipped"));
                    continue;
                }
                Some(Ok(kv)) => kv,
            };
            let lower = key.to_ascii_lowercase();
            if lower == "profile" {
                continue;
            }
            if let Some(at) = slot_of(&lower) {
                let (keys, bad) = keys_of(value);
                for name in &bad {
                    skipped.push(format!("line {n}: `{name}` in {key} is not a key; skipped"));
                }
                match keys {
                    Some(keys) => controls.keys[at] = keys,
                    None if bad.is_empty() => skipped.push(format!(
                        "line {n}: {key} names no key (`none` unbinds it); its keys stay"
                    )),
                    None => skipped.push(format!("line {n}: {key} keeps its keys")),
                }
                continue;
            }
            match lower.as_str() {
                "sensitivity" => match value.parse::<f32>() {
                    Ok(v) if v.is_finite() && (MIN_SENS..=MAX_SENS).contains(&v) => {
                        controls.sensitivity = v;
                    }
                    _ => skipped.push(format!(
                        "line {n}: sensitivity `{value}` is not a number from {MIN_SENS} to {MAX_SENS}; skipped"
                    )),
                },
                "walk_scale" | "ads_sensitivity" => match number(value) {
                    Some(v) if lower == "walk_scale" => controls.walk_scale = walk_scale(v),
                    Some(v) => controls.ads_sensitivity = ads_sensitivity(v),
                    None => skipped.push(format!(
                        "line {n}: {key} `{value}` is not a number; skipped"
                    )),
                },
                "invert_y" | "wheel_invert" | "keyboard_driving" | "lmb_melee" => match flag(value) {
                    Some(on) if lower == "invert_y" => controls.invert_y = on,
                    Some(on) if lower == "wheel_invert" => controls.wheel_invert = on,
                    Some(on) if lower == "lmb_melee" => controls.lmb_melee = on,
                    Some(on) => controls.keyboard_driving = on,
                    None => skipped.push(format!("line {n}: {key} `{value}` is not 0 or 1; skipped")),
                },
                "vehicle_auto_center" => match AutoCenter::parse(value) {
                    Some(mode) => controls.auto_center = mode,
                    None => skipped.push(format!(
                        "line {n}: {key} `{value}` is not 1, 0 or auto; skipped"
                    )),
                },
                _ if LARP_ONLY.contains(&lower.as_str()) || lower.starts_with(LARP_FLIGHT) => {
                    ignored.push(format!("line {n}: {key} is larp's alone; ignored"));
                }
                _ => ignored.push(format!("line {n}: {key} is not a key we know; ignored")),
            }
        }
        Parsed {
            controls,
            skipped,
            ignored,
        }
    }

    /// The keys of the slot named `name`.
    fn slot_keys(&self, name: &str) -> &[Key] {
        match slot_of(name) {
            Some(at) => &self.keys[at],
            None => &[],
        }
    }

    /// The keys bound to `target`, every slot's.
    fn keys_for(&self, target: Target) -> impl Iterator<Item = Key> {
        SLOTS
            .iter()
            .zip(&self.keys)
            .filter(move |(s, _)| s.target == target)
            .flat_map(|(_, keys)| keys.iter().copied())
    }

    /// Whether some binding that acts now names the mouse button `bit`: it
    /// then does that, and not its default (larp's `mouse_claimed`).
    fn claimed(&self, bit: u32, at: Seated) -> bool {
        SLOTS
            .iter()
            .zip(&self.keys)
            .any(|(s, keys)| s.target.acts(at) && keys.contains(&Key::Mouse(bit)))
    }

    /// Whether `key` is taken from its other bindings where the player sits:
    /// at the wheel Shift / Ctrl lean, and a seat's own keys (handbrake,
    /// horn, radio, headlights, flight) do only that (larp's `eval_buttons`
    /// and `eval_flight_buttons`).
    fn seat_takes(&self, key: Key, at: Seated) -> bool {
        let lean = matches!(key, Key::Vk(0x10 | 0x11 | 0xA0..=0xA3));
        (at.driving && lean)
            || SLOTS
                .iter()
                .zip(&self.keys)
                .any(|(s, keys)| s.target.seat_only() && s.target.acts(at) && keys.contains(&key))
    }

    /// Whether the weapon the player holds is wanted (`lmb_melee` or an
    /// `ads_sensitivity` other than 1): only then is it read.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn weapon_read(&self) -> bool {
        self.lmb_melee || self.ads_sensitivity != 1.0
    }

    /// The mouse look multiplier now: `sensitivity`, times
    /// `ads_sensitivity` while the stand-in pad last aimed a weapon on foot
    /// (for the stick and the 1:1 camera hook).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn look_sensitivity(&self) -> f32 {
        if ARMED_AIMING.load(Ordering::Relaxed) {
            (self.sensitivity * self.ads_sensitivity).max(0.01)
        } else {
            self.sensitivity
        }
    }

    /// Notes whether `pad`, made where the player is (`at`), aims a weapon
    /// on foot, for [`Controls::look_sensitivity`]; never with
    /// `ads_sensitivity` at 1.
    pub(super) fn note_aiming(&self, at: Situation, pad: &PadState) {
        let on = self.ads_sensitivity != 1.0 && armed_aiming(at, pad);
        ARMED_AIMING.store(on, Ordering::Relaxed);
    }

    /// Whether some pilot's-seat key is bound (Classic PC binds them): only
    /// then is that seat read and flown.
    pub(super) fn flight_keys(&self) -> bool {
        SLOTS
            .iter()
            .zip(&self.keys)
            .any(|(s, keys)| matches!(s.target, Target::Flight(_)) && !keys.is_empty())
    }

    /// Whether a key bound to the pad's Menu (`menu`, `pause`, `map`) is
    /// held: the mouse is then let go, as the pause menu wants a pointer.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn menu_held(&self, down: impl Fn(Key) -> bool) -> bool {
        self.keys_for(Target::Button(MENU)).any(down)
    }

    /// The keys and mouse buttons that press each pad control on foot, first
    /// choice first, for the button prompts' key caps (larp's `bound_keys`):
    /// the bindings in [`SLOTS`]' order (a control's named action before its
    /// other keys), the digits 1-4 after the D-pad's keys, a mouse button no
    /// binding names after the keys of the control it presses (middle the
    /// right stick's press, the side buttons the shoulders), and the right /
    /// left button before the shoot / aim keys. The wheel, the seats' own
    /// keys and the right stick's directions (the mouse) name nothing.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn prompt_keys(&self) -> Vec<(PadControl, Vec<Key>)> {
        use PadControl as C;
        let free = |bit: u32| !self.claimed(bit, Seated::default());
        let of = |target: Target| {
            let mut keys = Vec::new();
            for key in self.keys_for(target) {
                push_new(&mut keys, key);
            }
            keys
        };
        let then_mouse = |mut keys: Vec<Key>, bit: u32| {
            if free(bit) {
                push_new(&mut keys, Key::Mouse(bit));
            }
            keys
        };
        let mouse_first = |bit: u32, target: Target| {
            let mut keys = Vec::new();
            if free(bit) {
                keys.push(Key::Mouse(bit));
            }
            for key in of(target) {
                push_new(&mut keys, key);
            }
            keys
        };
        let then_digit = |mut keys: Vec<Key>, digit: u8| {
            if let Some(scan) = place_of(digit) {
                push_new(&mut keys, Key::Place(scan));
            }
            keys
        };
        let button = |bit: u32| of(Target::Button(bit));
        vec![
            (C::A, button(A)),
            (C::B, button(B)),
            (C::X, button(X)),
            (C::Y, button(Y)),
            (C::Menu, button(MENU)),
            (C::View, button(VIEW)),
            (C::Up, then_digit(button(UP), b'1')),
            (C::Down, then_digit(button(DOWN), b'2')),
            (C::Left, then_digit(button(LEFT), b'3')),
            (C::Right, then_digit(button(RIGHT), b'4')),
            (C::LeftShoulder, then_mouse(button(LEFT_SHOULDER), MB_X1)),
            (C::RightShoulder, then_mouse(button(RIGHT_SHOULDER), MB_X2)),
            (C::LeftStick, button(LEFT_STICK)),
            (C::RightStick, then_mouse(button(RIGHT_STICK), MB_MIDDLE)),
            (C::LeftTrigger, mouse_first(MB_RIGHT, Target::LeftTrigger)),
            (C::RightTrigger, mouse_first(MB_LEFT, Target::RightTrigger)),
            (C::LeftStickUp, of(Target::MoveUp)),
            (C::LeftStickDown, of(Target::MoveDown)),
            (C::LeftStickLeft, of(Target::MoveLeft)),
            (C::LeftStickRight, of(Target::MoveRight)),
        ]
    }

    /// The stand-in pad from the keys and the mouse, on foot.
    #[cfg(test)]
    pub(super) fn pad(&self, keys: &[KeyState], mouse: Mouse) -> PadState {
        self.pad_at(keys, mouse, Situation::default())
    }

    /// The stand-in pad from the keys and the mouse where the player is
    /// (larp's `mnk_pad`; see the module).
    pub(super) fn pad_at(&self, keys: &[KeyState], mouse: Mouse, at: Situation) -> PadState {
        let mb = mouse.buttons;
        let driving = self.keyboard_driving && at.seat == Some(Seat::Driver);
        let seated = Seated {
            driving,
            cinematic: driving && at.cinematic,
            flying: at.seat == Some(Seat::AircraftPilot) && self.flight_keys(),
        };
        // A key held that is not taken by the seat.
        let down = |k: Key| !self.seat_takes(k, seated) && held(k, keys, mb);
        let any = |target: Target| self.keys_for(target).any(down);
        // A seat's own keys.
        let seat_key = |target: Target| self.keys_for(target).any(|k| held(k, keys, mb));
        let full = |on: bool| f32::from(u8::from(on));
        let mut buttons = SLOTS
            .iter()
            .zip(&self.keys)
            .filter_map(|(s, bound)| match s.target {
                Target::Button(bit) => Some((bit, bound)),
                _ => None,
            })
            .filter(|(_, bound)| bound.iter().any(|&k| down(k)))
            .fold(0, |all, (bit, _)| all | bit);
        // `lmb_melee`: on foot, holding no weapon (as last read), the left
        // button also punches (X); with the weapon unknown, nothing (larp's
        // `apply_lmb_melee`).
        if self.lmb_melee
            && at.seat == Some(Seat::None)
            && !at.wheel_open
            && mb & MB_LEFT != 0
            && at.unarmed == Some(true)
        {
            buttons |= X;
        }
        // larp's fixed extras: the digits 1-4 are the D-pad.
        for (digit, bit) in [(b'1', UP), (b'2', DOWN), (b'3', LEFT), (b'4', RIGHT)] {
            if place_of(digit).is_some_and(|scan| down(Key::Place(scan))) {
                buttons |= bit;
            }
        }
        if any(Target::Focus) {
            buttons |= LEFT_STICK | RIGHT_STICK;
        }
        if seated.driving {
            for (target, bit) in [
                (Target::Horn, LEFT_STICK),
                (Target::Radio, LEFT),
                (Target::Headlights, X),
            ] {
                if seat_key(target) {
                    buttons |= bit;
                }
            }
            if !seated.cinematic && seat_key(Target::Handbrake) {
                buttons |= A;
            }
        }
        let fly = |f: Flight| full(seat_key(Target::Flight(f)));
        if seated.flying {
            for (f, bit) in [
                (Flight::YawLeft, X),
                (Flight::YawRight, B),
                (Flight::Fire, RIGHT_SHOULDER),
                (Flight::Gear, LEFT_STICK),
            ] {
                if fly(f) > 0.0 {
                    buttons |= bit;
                }
            }
        }
        // Mouse buttons no binding names: middle the right stick's press,
        // the side buttons the shoulders.
        let claimed = |bit: u32| self.claimed(bit, seated);
        for (bit, pad) in [
            (MB_MIDDLE, RIGHT_STICK),
            (MB_X1, LEFT_SHOULDER),
            (MB_X2, RIGHT_SHOULDER),
        ] {
            if mb & bit != 0 && !claimed(bit) {
                buttons |= pad;
            }
        }
        // The wheel: away from the player D-pad left, towards right (larp).
        let wheel = if self.wheel_invert {
            -mouse.wheel
        } else {
            mouse.wheel
        };
        if wheel > 0 {
            buttons |= LEFT;
        } else if wheel < 0 {
            buttons |= RIGHT;
        }
        // Right button aims (LT), left shoots (RT), unless a binding
        // names them.
        let mut left_trigger =
            full(any(Target::LeftTrigger) || (mb & MB_RIGHT != 0 && !claimed(MB_RIGHT)));
        let mut right_trigger =
            full(any(Target::RightTrigger) || (mb & MB_LEFT != 0 && !claimed(MB_LEFT)));
        let mut left_x = full(any(Target::MoveRight)) - full(any(Target::MoveLeft));
        let gas = full(any(Target::MoveUp));
        let brake = full(any(Target::MoveDown));
        let mut left_y = gas - brake;
        if seated.driving {
            if seated.cinematic {
                // Its prompts want the mouse's triggers beside W / S.
                left_trigger = left_trigger.max(brake);
                right_trigger = right_trigger.max(gas);
            } else {
                // The left button fires from the vehicle (RB) without the
                // right one strobing LB; it does not press RB while the
                // weapon wheel is open.
                left_trigger = full(any(Target::LeftTrigger)).max(brake);
                right_trigger = full(any(Target::RightTrigger)).max(gas);
                if mb & MB_LEFT != 0 && !claimed(MB_LEFT) && !at.wheel_open {
                    buttons |= RIGHT_SHOULDER;
                }
            }
            left_y = full(held(Key::Vk(0x10), keys, mb)) - full(held(Key::Vk(0x11), keys, mb));
        } else if seated.flying {
            left_x = (fly(Flight::RollRight) - fly(Flight::RollLeft) + left_x).clamp(-1.0, 1.0);
            left_y = (fly(Flight::PitchDown) - fly(Flight::PitchUp) + left_y).clamp(-1.0, 1.0);
            right_trigger = right_trigger.max(fly(Flight::ThrottleUp));
            left_trigger = left_trigger.max(fly(Flight::ThrottleDown));
        } else if self.keys_drive && (at.seat.is_none() || !self.keyboard_driving) {
            // `VICTORY_KEYS_DRIVE=1` where the seat is not known: the keys
            // that walk also drive, everywhere (on foot they also fire and
            // aim), as the fixed table does.
            left_trigger = left_trigger.max(brake);
            right_trigger = right_trigger.max(gas);
        }
        // `walk` held, out of the driver's and the pilot's seats: the left
        // stick shortened, its direction kept.
        if !seated.driving && !seated.flying && any(Target::Walk) {
            (left_x, left_y) = walk_stick(left_x, left_y, self.walk_scale);
        }
        // The mouse turns the right stick; while it rests, I / J / K / L
        // (by place) still do, as without the layer.
        let (right_x, right_y) = if mouse.look_x != 0.0 || mouse.look_y != 0.0 {
            (mouse.look_x, mouse.look_y)
        } else {
            let key_at = |c: u8| full(place_of(c).is_some_and(|s| down(Key::Place(s))));
            (key_at(b'L') - key_at(b'J'), key_at(b'I') - key_at(b'K'))
        };
        PadState {
            buttons,
            left_trigger,
            right_trigger,
            left_x,
            left_y,
            right_x,
            right_y,
        }
    }

    /// One line for the log: the profile, the options and a few bindings.
    pub(super) fn summary(&self) -> String {
        let names = |slot: &str| {
            self.slot_keys(slot)
                .iter()
                .map(|k| format!("{k:?}"))
                .collect::<Vec<_>>()
                .join("+")
        };
        format!(
            "profile {:?}, sensitivity {}, invert_y {}, wheel_invert {}, keyboard_driving {}, vehicle_auto_center {}, flight keys {}, keys_drive {}, walk [{}] at {}, lmb_melee {}, ads_sensitivity {}, sprint [{}], jump [{}], aim [{}], shoot [{}]",
            self.profile,
            self.sensitivity,
            self.invert_y,
            self.wheel_invert,
            self.keyboard_driving,
            self.auto_center.name(),
            self.flight_keys(),
            self.keys_drive,
            names("walk"),
            self.walk_scale,
            self.lmb_melee,
            self.ads_sensitivity,
            names("sprint"),
            names("jump"),
            names("aim_key"),
            names("shoot_key"),
        )
    }
}

/// Where the file is: `VICTORY_CONTROLS_INI`, else
/// `%LOCALAPPDATA%\victory\controls.ini`.
fn path() -> Option<std::path::PathBuf> {
    if let Some(explicit) = std::env::var_os("VICTORY_CONTROLS_INI").filter(|p| !p.is_empty()) {
        return Some(explicit.into());
    }
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(
        std::path::PathBuf::from(local)
            .join("victory")
            .join("controls.ini"),
    )
}

/// The file's controls, logged; Classic PC when there is none. The mouse
/// look options of `VICTORY_MOUSE_SENS` and `VICTORY_MOUSE_INVERT_Y`,
/// `VICTORY_KEYBOARD_DRIVING`, `VICTORY_VEHICLE_AUTO_CENTER`,
/// `VICTORY_WALK_SCALE`, `VICTORY_LMB_MELEE` and `VICTORY_ADS_SENS` win over
/// the file's; `VICTORY_KEYS_DRIVE` is read too.
fn load() -> Controls {
    let mut controls = match path() {
        None => {
            tracing::info!("controls.ini: no LOCALAPPDATA; larp's Classic PC layout");
            Controls::default()
        }
        Some(path) => match std::fs::read(&path) {
            Ok(bytes) => {
                let parsed = Controls::parse(&decode(&bytes));
                for line in &parsed.skipped {
                    tracing::warn!(path = %path.display(), "controls.ini: {line}");
                }
                for line in &parsed.ignored {
                    tracing::info!(path = %path.display(), "controls.ini: {line}");
                }
                parsed.controls
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!(path = %path.display(), "controls.ini: none; larp's Classic PC layout");
                Controls::default()
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "controls.ini: not read; larp's Classic PC layout");
                Controls::default()
            }
        },
    };
    if let Some(v) = std::env::var("VICTORY_MOUSE_SENS")
        .ok()
        .map(|v| v.trim().to_owned())
    {
        match v.parse::<f32>() {
            Ok(s) if s.is_finite() && (MIN_SENS..=MAX_SENS).contains(&s) => {
                controls.sensitivity = s
            }
            _ => {
                tracing::warn!(value = %v, "VICTORY_MOUSE_SENS is not a number from 0.05 to 10; ignored")
            }
        }
    }
    if let Ok(v) = std::env::var("VICTORY_MOUSE_INVERT_Y") {
        match flag(v.trim()) {
            Some(on) => controls.invert_y = on,
            None => tracing::warn!(value = %v, "VICTORY_MOUSE_INVERT_Y is not 0 or 1; ignored"),
        }
    }
    if let Ok(v) = std::env::var("VICTORY_KEYBOARD_DRIVING") {
        match flag(v.trim()) {
            Some(on) => controls.keyboard_driving = on,
            None => tracing::warn!(value = %v, "VICTORY_KEYBOARD_DRIVING is not 0 or 1; ignored"),
        }
    }
    if let Ok(v) = std::env::var("VICTORY_VEHICLE_AUTO_CENTER") {
        match AutoCenter::parse(&v) {
            Some(mode) => controls.auto_center = mode,
            None => tracing::warn!(
                value = %v,
                "VICTORY_VEHICLE_AUTO_CENTER is not 1, 0 or auto; ignored"
            ),
        }
    }
    if let Ok(v) = std::env::var("VICTORY_WALK_SCALE") {
        match number(&v) {
            Some(s) => controls.walk_scale = walk_scale(s),
            None => tracing::warn!(value = %v, "VICTORY_WALK_SCALE is not a number; ignored"),
        }
    }
    if let Ok(v) = std::env::var("VICTORY_LMB_MELEE") {
        match flag(v.trim()) {
            Some(on) => controls.lmb_melee = on,
            None => tracing::warn!(value = %v, "VICTORY_LMB_MELEE is not 0 or 1; ignored"),
        }
    }
    if let Ok(v) = std::env::var("VICTORY_ADS_SENS") {
        match number(&v) {
            Some(s) => controls.ads_sensitivity = ads_sensitivity(s),
            None => tracing::warn!(value = %v, "VICTORY_ADS_SENS is not a number; ignored"),
        }
    }
    controls.keys_drive = super::drive_keys();
    tracing::info!("keyboard and mouse: {}", controls.summary());
    controls
}

/// The controls in force, read once.
pub(super) fn current() -> &'static Controls {
    static CONTROLS: std::sync::LazyLock<Controls> = std::sync::LazyLock::new(load);
    &CONTROLS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key as the host reports it: its virtual key and its scan code.
    fn key(vk: u8, scan: u32) -> KeyState {
        KeyState {
            scan_code: scan,
            virtual_key: vk,
            ..Default::default()
        }
    }

    fn pad(c: &Controls, keys: &[KeyState]) -> PadState {
        c.pad(keys, Mouse::default())
    }

    #[test]
    fn keys_read_as_larp_names_them() {
        assert_eq!(parse_key("W"), Some(Key::Place(0x11)));
        assert_eq!(parse_key("q"), Some(Key::Place(0x10)));
        assert_eq!(parse_key("1"), Some(Key::Place(0x02)));
        assert_eq!(parse_key("0"), Some(Key::Place(0x0B)));
        assert_eq!(parse_key("M"), Some(Key::Place(0x32)));
        assert_eq!(parse_key(" space "), Some(Key::Vk(0x20)));
        assert_eq!(parse_key("Shift"), Some(Key::Vk(0x10)));
        assert_eq!(parse_key("CAPSLOCK"), Some(Key::Vk(0x14)));
        assert_eq!(parse_key("F1"), Some(Key::Vk(0x70)));
        assert_eq!(parse_key("F12"), Some(Key::Vk(0x7B)));
        assert_eq!(parse_key("NUM7"), Some(Key::Vk(0x67)));
        assert_eq!(parse_key("Numpad0"), Some(Key::Vk(0x60)));
        assert_eq!(parse_key("NUMADD"), Some(Key::Vk(0x6B)));
        assert_eq!(parse_key("MOUSE3"), Some(Key::Mouse(MB_MIDDLE)));
        assert_eq!(parse_key("lmb"), Some(Key::Mouse(MB_LEFT)));
        assert_eq!(parse_key("0x05"), Some(Key::Mouse(MB_X1)));
        assert_eq!(parse_key("0xC0"), Some(Key::Vk(0xC0)));
        for bad in ["", "F13", "F0", "NUM10", "FOO", "0x", "0xZZ", "0x00", "é"] {
            assert_eq!(parse_key(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn without_a_file_the_layout_is_classic_pc() {
        let c = Controls::default();
        assert_eq!(c.profile, Profile::Classic);
        // Space A, B X, Shift the left stick's press, Ctrl B, F and E Y.
        assert_eq!(pad(&c, &[key(0x20, 0x39)]).buttons, A);
        assert_eq!(pad(&c, &[key(b'B', 0x30)]).buttons, X);
        assert_eq!(pad(&c, &[key(0xA0, 0x2A)]).buttons, LEFT_STICK);
        assert_eq!(pad(&c, &[key(0xA3, 0xE01D)]).buttons, B);
        assert_eq!(pad(&c, &[key(b'E', 0x12)]).buttons, Y);
        assert_eq!(pad(&c, &[key(b'F', 0x21)]).buttons, Y);
        assert_eq!(
            pad(&c, &[key(0x14, 0x3A)]).buttons,
            LEFT_STICK | RIGHT_STICK
        );
        assert_eq!(pad(&c, &[key(b'M', 0x32)]).buttons, VIEW);
        assert_eq!(pad(&c, &[key(b'T', 0x14)]).buttons, UP);
        assert_eq!(pad(&c, &[key(b'3', 0x04)]).buttons, LEFT);
        let walk = pad(&c, &[key(b'W', 0x11), key(b'D', 0x20)]);
        assert_eq!((walk.left_x, walk.left_y), (1.0, 1.0));
        let triggers = pad(&c, &[key(b'Z', 0x2C), key(b'X', 0x2D)]);
        assert_eq!((triggers.left_trigger, triggers.right_trigger), (1.0, 1.0));
        assert_eq!(pad(&c, &[]), PadState::default());
    }

    #[test]
    fn letters_are_places_whatever_the_layout() {
        let c = Controls::default();
        // Wine with a French layout: the key above S gives Z, at A's place Q.
        let forward = pad(&c, &[key(b'Z', 0x11)]);
        assert_eq!((forward.left_y, forward.left_trigger), (1.0, 0.0));
        assert_eq!(pad(&c, &[key(b'Q', 0x1E)]).left_x, -1.0);
        // The key the layout calls W sits at Z's place: aim, not forward.
        let w = pad(&c, &[key(b'W', 0x2C)]);
        assert_eq!((w.left_y, w.left_trigger), (0.0, 1.0));
    }

    #[test]
    fn the_mouse_buttons_and_wheel() {
        let c = Controls::default();
        let mouse = |buttons: u32, wheel: i32| {
            c.pad(
                &[],
                Mouse {
                    buttons,
                    wheel,
                    ..Default::default()
                },
            )
        };
        let left = mouse(MB_LEFT, 0);
        assert_eq!(
            (left.right_trigger, left.left_trigger, left.buttons),
            (1.0, 0.0, 0)
        );
        assert_eq!(mouse(MB_RIGHT, 0).left_trigger, 1.0);
        // Classic PC binds the middle button to cover (RB).
        assert_eq!(mouse(MB_MIDDLE, 0).buttons, RIGHT_SHOULDER);
        assert_eq!(mouse(MB_X1, 0).buttons, LEFT_SHOULDER);
        assert_eq!(mouse(MB_X2, 0).buttons, RIGHT_SHOULDER);
        assert_eq!(mouse(0, 1).buttons, LEFT);
        assert_eq!(mouse(0, -1).buttons, RIGHT);
        // Modern PC leaves the middle button free: the right stick's press.
        let modern = Controls::of(Profile::Modern);
        let middle = modern.pad(
            &[],
            Mouse {
                buttons: MB_MIDDLE,
                ..Default::default()
            },
        );
        assert_eq!(middle.buttons, RIGHT_STICK);
        // The wheel turned round.
        let inverted = Controls {
            wheel_invert: true,
            ..Controls::default()
        };
        let up = inverted.pad(
            &[],
            Mouse {
                wheel: 1,
                ..Default::default()
            },
        );
        assert_eq!(up.buttons, RIGHT);
    }

    #[test]
    fn a_binding_on_a_mouse_button_takes_it_from_its_default() {
        let parsed = Controls::parse("melee = MOUSE1\nshoot_key = MOUSE4\n");
        assert!(parsed.skipped.is_empty() && parsed.ignored.is_empty());
        let c = parsed.controls;
        let left = c.pad(
            &[],
            Mouse {
                buttons: MB_LEFT,
                ..Default::default()
            },
        );
        assert_eq!((left.buttons, left.right_trigger), (X, 0.0));
        let side = c.pad(
            &[],
            Mouse {
                buttons: MB_X1,
                ..Default::default()
            },
        );
        assert_eq!((side.buttons, side.right_trigger), (0, 1.0));
    }

    #[test]
    fn the_mouse_look_turns_the_right_stick_and_ijkl_do_while_it_rests() {
        let c = Controls::default();
        let look = c.pad(
            &[key(b'L', 0x26)],
            Mouse {
                look_x: -0.5,
                look_y: 0.25,
                ..Default::default()
            },
        );
        assert_eq!((look.right_x, look.right_y), (-0.5, 0.25));
        let keys = c.pad(&[key(b'L', 0x26), key(b'I', 0x17)], Mouse::default());
        assert_eq!((keys.right_x, keys.right_y), (1.0, 1.0));
    }

    #[test]
    fn the_example_file_reads_whole() {
        // larp's docs/controls.example.ini, its option and binding lines.
        let text = "\u{FEFF}; comment\nprofile = classic\n\nsensitivity = 1.0\ninvert_y = 0\n\
            wheel_invert = 0\nvehicle_auto_center = 1\nkeyboard_driving = 1\nmove_up = W\n\
            move_down = S\nmove_left = A\nmove_right = D\nsprint = SPACE\nconfirm = ENTER\n\
            jump = B\nreload = CTRL\ncancel = BACKSPACE\nenter_vehicle = F, E\ninteract = none\n\
            weapon_wheel = TAB\ncover = Q, MOUSE3\ncrouch = SHIFT\nlook_behind = C\n\
            focus = CAPSLOCK\nview = V, M\nmenu = ESC\npause = P\nmap = none\n\
            right_stick_mouse = ALT\nhandbrake = SPACE\naim_key = Z\nshoot_key = X\n\
            dpad_up = UP, T\ndpad_down = DOWN\ndpad_left = LEFT\ndpad_right = RIGHT\nhorn = G\n\
            radio_wheel = Q\nheadlights = H\nwalk = G\nleft_stick_drag = MOUSE4\n\
            right_stick_drag = R, MOUSE5\n; flight_gear = G\n";
        let parsed = Controls::parse(text);
        assert!(parsed.skipped.is_empty(), "{:?}", parsed.skipped);
        assert_eq!(parsed.controls, Controls::default());
        // Every larp-only key is said to be larp's, none is unknown.
        assert_eq!(parsed.ignored.len(), 3, "{:?}", parsed.ignored);
        assert!(
            parsed.ignored.iter().all(|l| l.contains("larp's alone")),
            "{:?}",
            parsed.ignored
        );
    }

    #[test]
    fn options_sections_comments_and_aliases() {
        let text = "[controls]\nsensitivity = 2.5 ; faster\nINVERT_Y = yes\nwheel_invert = on\n\
            # Darner's names\nA = G, Enter\nrt = MOUSE5\n";
        let parsed = Controls::parse(text);
        assert!(
            parsed.skipped.is_empty() && parsed.ignored.is_empty(),
            "{parsed:?}"
        );
        let c = parsed.controls;
        assert_eq!(
            (c.sensitivity, c.invert_y, c.wheel_invert),
            (2.5, true, true)
        );
        assert_eq!(pad(&c, &[key(b'G', 0x22)]).buttons, A);
        assert_eq!(pad(&c, &[key(0x0D, 0x1C)]).buttons, A);
        // `A` is `sprint`: Space no longer presses A.
        assert_eq!(pad(&c, &[key(0x20, 0x39)]).buttons, 0);
        assert_eq!(
            c.pad(
                &[],
                Mouse {
                    buttons: MB_X2,
                    ..Default::default()
                }
            )
            .right_trigger,
            1.0
        );
    }

    #[test]
    fn the_modern_profile_and_bindings_left_out() {
        let parsed = Controls::parse("jump = MOUSE4\nprofile = modern\n");
        assert!(parsed.skipped.is_empty());
        let c = parsed.controls;
        assert_eq!(c.profile, Profile::Modern);
        // Modern: Shift is A (sprint), R is B; jump moved to the side button.
        assert_eq!(pad(&c, &[key(0xA1, 0xE036)]).buttons, A);
        assert_eq!(pad(&c, &[key(b'R', 0x13)]).buttons, B);
        assert_eq!(pad(&c, &[key(0x20, 0x39)]).buttons, 0);
        assert_eq!(
            c.pad(
                &[],
                Mouse {
                    buttons: MB_X1,
                    ..Default::default()
                }
            )
            .buttons,
            X
        );
        // `custom` starts from Classic PC.
        let custom = Controls::parse("profile = custom\njump = H\n").controls;
        assert_eq!(pad(&custom, &[key(0x20, 0x39)]).buttons, A);
        assert_eq!(pad(&custom, &[key(b'H', 0x23)]).buttons, X);
        assert_eq!(pad(&custom, &[key(b'B', 0x30)]).buttons, 0);
    }

    #[test]
    fn bad_values_are_skipped_and_unknown_keys_ignored() {
        let text = "sensitivity = fast\nsensitivity = 50\ninvert_y = maybe\njump = FOO\n\
            sprint = BAR, H\ncover =\nreload = none\nnot a line\nprofile = arcade\nwhatever = 3\n";
        let parsed = Controls::parse(text);
        let c = &parsed.controls;
        assert_eq!((c.sensitivity, c.invert_y), (1.0, false));
        // `jump = FOO`: nothing read, B stays melee (X).
        assert_eq!(pad(c, &[key(b'B', 0x30)]).buttons, X);
        // `sprint = BAR, H`: H read, BAR skipped.
        assert_eq!(pad(c, &[key(b'H', 0x23)]).buttons, A);
        assert_eq!(pad(c, &[key(0x20, 0x39)]).buttons, 0);
        // `cover =`: empty, Q stays cover.
        assert_eq!(pad(c, &[key(b'Q', 0x10)]).buttons, RIGHT_SHOULDER);
        // `reload = none`: Ctrl unbound.
        assert_eq!(pad(c, &[key(0xA2, 0x1D)]).buttons, 0);
        assert_eq!(c.profile, Profile::Classic);
        assert_eq!(parsed.skipped.len(), 9, "{:?}", parsed.skipped);
        assert!(parsed.skipped.iter().any(|l| l.starts_with("line 8:")));
        assert_eq!(parsed.ignored.len(), 1, "{:?}", parsed.ignored);
        assert!(parsed.ignored[0].starts_with("line 10: whatever"));
    }

    #[test]
    fn menu_keys_are_known() {
        let c = Controls::default();
        assert!(c.menu_held(|k| k == Key::Vk(0x1B)));
        assert!(c.menu_held(|k| k == Key::Place(0x19)));
        assert!(!c.menu_held(|k| k == Key::Place(0x32)));
    }

    fn seated(seat: Seat) -> Situation {
        Situation {
            seat: Some(seat),
            ..Situation::default()
        }
    }

    const SPACE: (u8, u32) = (0x20, 0x39);
    const LSHIFT: (u8, u32) = (0xA0, 0x2A);
    const LCTRL: (u8, u32) = (0xA2, 0x1D);

    fn k((vk, scan): (u8, u32)) -> KeyState {
        key(vk, scan)
    }

    #[test]
    fn at_the_wheel_the_keys_drive() {
        let c = Controls::default();
        assert!(c.keyboard_driving);
        let wheel = |keys: &[KeyState], mouse: u32| {
            c.pad_at(
                keys,
                Mouse {
                    buttons: mouse,
                    ..Default::default()
                },
                seated(Seat::Driver),
            )
        };
        // W gas, S brake, A / D steer; the stick does not move forward.
        let gas = wheel(&[key(b'W', 0x11)], 0);
        assert_eq!(
            (gas.right_trigger, gas.left_trigger, gas.left_y),
            (1.0, 0.0, 0.0)
        );
        let brake = wheel(&[key(b'S', 0x1F)], 0);
        assert_eq!((brake.left_trigger, brake.right_trigger), (1.0, 0.0));
        assert_eq!(wheel(&[key(b'A', 0x1E)], 0).left_x, -1.0);
        // Shift / Ctrl lean, and no longer sprint / crouch.
        let up = wheel(&[k(LSHIFT)], 0);
        assert_eq!((up.left_y, up.buttons), (1.0, 0));
        let down = wheel(&[k(LCTRL)], 0);
        assert_eq!((down.left_y, down.buttons), (-1.0, 0));
        // Space the handbrake (A); G the horn, Q the radio (not cover), H the
        // headlights.
        assert_eq!(wheel(&[k(SPACE)], 0).buttons, A);
        assert_eq!(wheel(&[key(b'G', 0x22)], 0).buttons, LEFT_STICK);
        assert_eq!(wheel(&[key(b'Q', 0x10)], 0).buttons, LEFT);
        assert_eq!(wheel(&[key(b'H', 0x23)], 0).buttons, X);
        // The left button fires (RB), the right one does nothing.
        let left = wheel(&[], MB_LEFT);
        assert_eq!((left.buttons, left.right_trigger), (RIGHT_SHOULDER, 0.0));
        assert_eq!(wheel(&[], MB_RIGHT), PadState::default());
        // Not while the weapon wheel is open.
        let open = c.pad_at(
            &[],
            Mouse {
                buttons: MB_LEFT,
                ..Default::default()
            },
            Situation {
                wheel_open: true,
                ..seated(Seat::Driver)
            },
        );
        assert_eq!(open.buttons, 0);
        // On foot the same keys do what they did.
        let foot = c.pad_at(
            &[key(b'Q', 0x10), key(b'W', 0x11)],
            Mouse::default(),
            seated(Seat::None),
        );
        assert_eq!(
            (foot.buttons, foot.left_y, foot.right_trigger),
            (RIGHT_SHOULDER, 1.0, 0.0)
        );
        assert_eq!(
            c.pad_at(&[key(b'G', 0x22)], Mouse::default(), seated(Seat::None)),
            PadState::default()
        );
    }

    #[test]
    fn a_passenger_or_keyboard_driving_off_keeps_the_keys() {
        let c = Controls::default();
        let passenger = c.pad_at(
            &[key(b'W', 0x11), k(LSHIFT)],
            Mouse::default(),
            seated(Seat::Passenger),
        );
        assert_eq!(
            (passenger.left_y, passenger.right_trigger, passenger.buttons),
            (1.0, 0.0, LEFT_STICK)
        );
        let off = Controls {
            keyboard_driving: false,
            ..Controls::default()
        };
        let wheel = off.pad_at(
            &[key(b'W', 0x11), k(SPACE)],
            Mouse::default(),
            seated(Seat::Driver),
        );
        assert_eq!(
            (wheel.left_y, wheel.right_trigger, wheel.buttons),
            (1.0, 0.0, A)
        );
    }

    #[test]
    fn in_the_cinematic_camera_the_mouse_and_space_are_their_own() {
        let c = Controls::default();
        let cinematic = Situation {
            cinematic: true,
            ..seated(Seat::Driver)
        };
        let both = c.pad_at(
            &[key(b'W', 0x11)],
            Mouse {
                buttons: MB_RIGHT,
                ..Default::default()
            },
            cinematic,
        );
        assert_eq!(
            (both.left_trigger, both.right_trigger, both.buttons),
            (1.0, 1.0, 0)
        );
        // Space is `sprint` (A) here too in Classic PC; in Modern PC it is
        // `jump` (X), and the handbrake yields to it.
        assert_eq!(
            c.pad_at(&[k(SPACE)], Mouse::default(), cinematic).buttons,
            A
        );
        let modern = Controls {
            keyboard_driving: true,
            ..Controls::of(Profile::Modern)
        };
        assert_eq!(
            modern
                .pad_at(&[k(SPACE)], Mouse::default(), cinematic)
                .buttons,
            X
        );
        assert_eq!(
            modern
                .pad_at(&[k(SPACE)], Mouse::default(), seated(Seat::Driver))
                .buttons,
            A
        );
    }

    #[test]
    fn in_the_pilots_seat_the_flight_keys_fly() {
        let c = Controls::default();
        assert!(c.flight_keys());
        let fly = |keys: &[KeyState]| c.pad_at(keys, Mouse::default(), seated(Seat::AircraftPilot));
        let nose_down = fly(&[key(b'W', 0x11)]);
        assert_eq!((nose_down.left_y, nose_down.right_trigger), (1.0, 0.0));
        assert_eq!(fly(&[key(b'S', 0x1F)]).left_y, -1.0);
        assert_eq!(fly(&[key(b'D', 0x20)]).left_x, 1.0);
        // Q yaws (X) instead of cover, E (B) instead of leaving, Space fires
        // (RB), G the gear (the left stick's press).
        assert_eq!(fly(&[key(b'Q', 0x10)]).buttons, X);
        assert_eq!(fly(&[key(b'E', 0x12)]).buttons, B);
        assert_eq!(fly(&[k(SPACE)]).buttons, RIGHT_SHOULDER);
        assert_eq!(fly(&[key(b'G', 0x22)]).buttons, LEFT_STICK);
        assert_eq!(fly(&[key(0x6B, 0x4E)]).right_trigger, 1.0);
        assert_eq!(fly(&[key(0x6D, 0x4A)]).left_trigger, 1.0);
        // F still leaves; the mouse's triggers stay.
        assert_eq!(fly(&[key(b'F', 0x21)]).buttons, Y);
        let modern = Controls::of(Profile::Modern);
        assert!(!modern.flight_keys());
        let on_foot_keys = modern.pad_at(
            &[key(b'W', 0x11)],
            Mouse::default(),
            seated(Seat::AircraftPilot),
        );
        assert_eq!(on_foot_keys.left_y, 1.0);
    }

    #[test]
    fn keys_drive_presses_the_triggers_where_the_seat_is_not_known() {
        let c = Controls {
            keys_drive: true,
            ..Controls::default()
        };
        let unknown = c.pad_at(&[key(b'W', 0x11)], Mouse::default(), Situation::default());
        assert_eq!((unknown.left_y, unknown.right_trigger), (1.0, 1.0));
        assert_eq!(
            c.pad_at(&[key(b'S', 0x1F)], Mouse::default(), Situation::default())
                .left_trigger,
            1.0
        );
        // The seat known and keyboard driving on: only at the wheel.
        let foot = c.pad_at(&[key(b'W', 0x11)], Mouse::default(), seated(Seat::None));
        assert_eq!(foot.right_trigger, 0.0);
        // Keyboard driving off: everywhere again.
        let off = Controls {
            keyboard_driving: false,
            ..c
        };
        assert_eq!(
            off.pad_at(&[key(b'W', 0x11)], Mouse::default(), seated(Seat::None))
                .right_trigger,
            1.0
        );
        // Without it, nothing of the kind.
        assert_eq!(
            pad(&Controls::default(), &[key(b'W', 0x11)]).right_trigger,
            0.0
        );
    }

    #[test]
    fn the_vehicle_options_read() {
        let parsed =
            Controls::parse("keyboard_driving = 0\nvehicle_auto_center = auto\nhorn = none\n");
        assert!(
            parsed.skipped.is_empty() && parsed.ignored.is_empty(),
            "{parsed:?}"
        );
        let c = parsed.controls;
        assert_eq!(
            (c.keyboard_driving, c.auto_center),
            (false, AutoCenter::Auto)
        );
        assert_eq!(
            c.pad_at(&[key(b'G', 0x22)], Mouse::default(), seated(Seat::Driver)),
            PadState::default()
        );
        let modern = Controls::parse("profile = modern\n").controls;
        assert_eq!(
            (modern.keyboard_driving, modern.auto_center),
            (false, AutoCenter::On)
        );
        let bad = Controls::parse(
            "vehicle_auto_center = 2\nkeyboard_driving = maybe\nflight_mouse = 1\n",
        );
        assert_eq!(bad.skipped.len(), 2, "{:?}", bad.skipped);
        assert_eq!(bad.ignored.len(), 1, "{:?}", bad.ignored);
        assert_eq!(bad.controls, Controls::default());
    }

    #[test]
    fn walk_lmb_melee_and_the_aiming_sensitivity() {
        let parsed = Controls::parse("walk_scale = 0.5\nlmb_melee = 1\nads_sensitivity = 0.5\n");
        assert!(
            parsed.skipped.is_empty() && parsed.ignored.is_empty(),
            "{parsed:?}"
        );
        let c = parsed.controls;
        assert_eq!(
            (c.walk_scale, c.lmb_melee, c.ads_sensitivity),
            (0.5, true, 0.5)
        );
        assert!(c.weapon_read());
        // Classic PC: G held walks, the stick shortened, its direction kept.
        let walk = pad(&c, &[key(b'W', 0x11), key(b'D', 0x20), key(b'G', 0x22)]);
        let half = 0.5 / 2f32.sqrt();
        assert!(
            (walk.left_x - half).abs() < 1e-6 && (walk.left_y - half).abs() < 1e-6,
            "{walk:?}"
        );
        assert_eq!(pad(&c, &[key(b'G', 0x22)]), PadState::default());
        // At the wheel G is the horn; the walk key does not shorten driving.
        let driving = c.pad_at(&[key(b'G', 0x22)], Mouse::default(), seated(Seat::Driver));
        assert_eq!(driving.buttons, LEFT_STICK);
        // The left button punches (X) on foot only when no weapon is known
        // to be held, and still shoots (RT).
        let lmb = Mouse {
            buttons: MB_LEFT,
            ..Default::default()
        };
        let on_foot = |unarmed| Situation {
            unarmed,
            ..seated(Seat::None)
        };
        let punch = c.pad_at(&[], lmb, on_foot(Some(true)));
        assert_eq!((punch.buttons, punch.right_trigger), (X, 1.0));
        assert_eq!(c.pad_at(&[], lmb, on_foot(Some(false))).buttons, 0);
        assert_eq!(c.pad_at(&[], lmb, on_foot(None)).buttons, 0);
        assert_eq!(c.pad_at(&[], lmb, seated(Seat::Driver)).buttons & X, 0);
        assert_eq!(
            Controls::default()
                .pad_at(&[], lmb, on_foot(Some(true)))
                .buttons,
            0
        );
        // Aiming: on foot, a weapon held, the left trigger down, no wheel.
        let rmb = Mouse {
            buttons: MB_RIGHT,
            ..Default::default()
        };
        let aim = c.pad_at(&[], rmb, on_foot(Some(false)));
        assert!(armed_aiming(on_foot(Some(false)), &aim));
        assert!(!armed_aiming(on_foot(Some(true)), &aim));
        assert!(!armed_aiming(on_foot(None), &aim));
        assert!(!armed_aiming(
            Situation {
                wheel_open: true,
                ..on_foot(Some(false))
            },
            &aim
        ));
        assert!(!armed_aiming(on_foot(Some(false)), &PadState::default()));
        c.note_aiming(on_foot(Some(false)), &aim);
        assert_eq!(c.look_sensitivity(), 0.5);
        // `ads_sensitivity` at 1: never noted.
        Controls::default().note_aiming(on_foot(Some(false)), &aim);
        assert_eq!(c.look_sensitivity(), 1.0);
        // Clamped as larp clamps them; `walk = none` unbinds G.
        let clamped = Controls::parse(
            "walk_scale = 2\nads_sensitivity = 0\nlmb_melee = maybe\nwalk = none\n",
        );
        assert_eq!(clamped.skipped.len(), 1, "{:?}", clamped.skipped);
        let c = clamped.controls;
        assert_eq!(
            (c.walk_scale, c.ads_sensitivity, c.lmb_melee),
            (0.95, 0.1, false)
        );
        assert_eq!(pad(&c, &[key(b'W', 0x11), key(b'G', 0x22)]).left_y, 1.0);
        // Modern PC binds no walk key; nothing asks for the weapon.
        assert!(Controls::of(Profile::Modern).slot_keys("walk").is_empty());
        assert!(!Controls::default().weapon_read());
    }

    #[test]
    fn utf16_files_read() {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "jump = H\r\n".encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        let c = Controls::parse(&decode(&bytes)).controls;
        assert_eq!(pad(&c, &[key(b'H', 0x23)]).buttons, X);
        assert_eq!(decode(b"a = \xE9"), "a = \u{FFFD}");
    }
}
