//! Keyboard key caps in place of the title's Xbox button pictures, for the
//! keyboard-and-mouse layer (`VICTORY_KBM_GTA=1`; `VICTORY_PROMPTS`).
//!
//! The title draws a control's prompt ("press A", "hold RT") as an icon of
//! one UI movie, picked by an icon number, and has icons for gamepad
//! controls only. [`key_caps`] redraws that movie: each icon becomes a white
//! key cap with the name of the key or mouse button that presses the icon's
//! control in `controls.ini` (as read at start, on foot). [`hook`] hands the
//! redrawn movie to the title. The movie is recognised by its structure, and
//! nothing of it is kept here. The labels are outlines of the host's fonts
//! ([`font`]: Segoe UI, or Tahoma under Wine, and a face with arrows for the
//! signs); a control none of whose keys can be drawn keeps its gamepad
//! picture, as do the right stick's directions (the mouse) and the title's
//! animated prompts.
//!
//! `VICTORY_PROMPTS`, read once at start and only with the layer on:
//! `auto` (unset) key caps unless a host pad is connected at start,
//! `keyboard` key caps anyway, `xbox` the title's own pictures. Without
//! `VICTORY_KBM_GTA=1` nothing here is placed.
//!
//! Ported from ReTerryDavis/ReVIctory `apps/victory/src/prompts.rs`,
//! `prompts/font.rs` and `prompts/hook.rs` (afaf44d, SovietBearz0r; the
//! bound keys from f015b67), as gamingwithhomie/larp carries them
//! (`crates/larp-game/src/prompts*`, b8c34eb5, with 5c925a0a's Wine font
//! fallbacks and labels; larp has them from tyr0nsur/Darner 02c8969), all
//! GPL-3.0-or-later. Changed here: the keys come from our `controls.ini`
//! bindings ([`super::controls::Controls::prompt_keys`]), a letter is named
//! as the layout prints it at its place, a control falls back to its next key
//! when a character of the first has no glyph, the sites are checked by
//! their bytes, and the PlayStation symbols and the live style switch are
//! left out.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use victory_formats::gfx::{self, Change, Contour, Depth, Edge, Movie, Placement, Point, Sprite};

use super::controls::{Key, MB_LEFT, MB_MIDDLE, MB_RIGHT, MB_X1, MB_X2, PadControl, letter_at};

mod font;
mod hook;

/// The icon numbers and the gamepad controls each one pictures: the
/// numbers in the class names of the icon movie's sprites (Series 1.0.2.1),
/// matched to the pictures the title's own icons show (upstream's table).
const ICONS: &[(u32, &[PadControl])] = {
    use PadControl as C;
    const LEFT: &[PadControl] = &[
        C::LeftStickUp,
        C::LeftStickLeft,
        C::LeftStickDown,
        C::LeftStickRight,
    ];
    const RIGHT: &[PadControl] = &[
        C::RightStickUp,
        C::RightStickLeft,
        C::RightStickDown,
        C::RightStickRight,
    ];
    const PAD: &[PadControl] = &[C::Up, C::Down, C::Left, C::Right];
    &[
        (4, &[C::Up]),
        (5, &[C::Down]),
        (6, &[C::Left]),
        (7, &[C::Right]),
        (8, PAD),
        (9, PAD),
        (10, &[C::Up, C::Down]),
        (11, &[C::Left, C::Right]),
        (12, &[C::LeftStickUp]),
        (13, &[C::LeftStickDown]),
        (14, &[C::LeftStickLeft]),
        (15, &[C::LeftStickRight]),
        (16, &[C::LeftStick]),
        (17, LEFT),
        (18, &[C::LeftStickUp, C::LeftStickDown]),
        (19, &[C::LeftStickLeft, C::LeftStickRight]),
        (20, LEFT),
        (21, &[C::RightStickUp]),
        (22, &[C::RightStickDown]),
        (23, &[C::RightStickLeft]),
        (24, &[C::RightStickRight]),
        (25, &[C::RightStick]),
        (26, RIGHT),
        (27, &[C::RightStickUp, C::RightStickDown]),
        (28, &[C::RightStickLeft, C::RightStickRight]),
        (29, RIGHT),
        (30, &[C::A]),
        (31, &[C::B]),
        (32, &[C::X]),
        (33, &[C::Y]),
        (34, &[C::LeftShoulder]),
        (35, &[C::LeftTrigger]),
        (36, &[C::RightShoulder]),
        (37, &[C::RightTrigger]),
        (38, &[C::Menu]),
        (39, &[C::View]),
        (58, LEFT),
        (59, RIGHT),
    ]
};

/// A movie with fewer icons than this is not the icon movie.
const FEWEST_ICONS: usize = 20;
/// Controls whose icons the icon movie has besides.
const FACE_BUTTONS: [PadControl; 4] = [PadControl::A, PadControl::B, PadControl::X, PadControl::Y];

/// One icon cell: 64 pixels of 20 twips, the size of the title's own icon
/// pictures (Series 1.0.2.1).
const CELL_TWIPS: i32 = 1280;
/// The cap's distance from the cell's edge and its corner radius.
const CAP_MARGIN_TWIPS: i32 = 50;
const CAP_RADIUS_TWIPS: i32 = 220;
/// The label's distance from the cell's edge.
const LABEL_MARGIN_TWIPS: i32 = 250;
/// The tallest a row of a label is drawn: half the cell, so that a letter
/// and a sign of one key are drawn the same height.
const TALLEST_ROW_TWIPS: f64 = 640.0;
/// The distance between a label's two rows, in ems.
const ROW_EMS: f64 = 1.05;

const WHITE: [u8; 4] = [0xFF; 4];
const BLACK: [u8; 4] = [0, 0, 0, 0xFF];

/// A position in ems, x right; y up from the baseline in a glyph, down from
/// the first row's baseline once placed in a label.
type EmPoint = [f64; 2];

/// A character's outline, outer contours clockwise, and how far the pen
/// moves after it.
#[derive(Clone, Debug, PartialEq)]
struct Glyph {
    contours: Vec<Contour<EmPoint>>,
    advance_ems: f64,
}

/// Each control's key-cap labels, first choice first.
type Labels = [(PadControl, Vec<&'static str>)];

/// The labels in force, set once before the hook is placed.
static LABELS: OnceLock<Vec<(PadControl, Vec<&'static str>)>> = OnceLock::new();

/// What `VICTORY_PROMPTS` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    /// `auto` (or unset): key caps unless a host pad is connected at start.
    Auto,
    /// `keyboard` (`keys`, `keycaps`, `kb`): key caps.
    Keys,
    /// `xbox`: the title's own pictures.
    Xbox,
}

/// `VICTORY_PROMPTS`'s value read; `Err` with the value when it is none of
/// larp's words we know (`playstation` among them: no symbols here).
fn asked(value: Option<&str>) -> Result<Asked, String> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(Asked::Auto);
    };
    match value.to_ascii_lowercase().as_str() {
        "auto" => Ok(Asked::Auto),
        "keyboard" | "keys" | "keycaps" | "kb" => Ok(Asked::Keys),
        "xbox" => Ok(Asked::Xbox),
        _ => Err(value.to_owned()),
    }
}

/// The digits and the US letters, each label one of them.
const CHARACTERS: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// A digit's or an upper-case letter's label.
fn character_label(c: u8) -> Option<&'static str> {
    let at = CHARACTERS.bytes().position(|b| b == c)?;
    CHARACTERS.get(at..=at)
}

/// What a key cap shows for a virtual key; `None` for a key without one
/// (upstream's labels and larp's additions; the punctuation keys, whose
/// print depends on the layout, have none).
fn vk_label(vk: u8) -> Option<&'static str> {
    const NUMPAD: [&str; 10] = [
        "Num0", "Num1", "Num2", "Num3", "Num4", "Num5", "Num6", "Num7", "Num8", "Num9",
    ];
    const FUNCTION: [&str; 12] = [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
    ];
    Some(match vk {
        0x01 => "LMB",
        0x02 => "RMB",
        0x04 => "MMB",
        0x05 => "M4",
        0x06 => "M5",
        0x08 => "\u{232B}",
        0x09 => "Tab",
        0x0D => "\u{21B5}",
        0x10 | 0xA0 | 0xA1 => "Shift",
        0x11 | 0xA2 | 0xA3 => "Ctrl",
        0x12 | 0xA4 | 0xA5 => "Alt",
        0x14 => "Caps",
        0x1B => "Esc",
        0x20 => "Space",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "\u{2190}",
        0x26 => "\u{2191}",
        0x27 => "\u{2192}",
        0x28 => "\u{2193}",
        0x2D => "Ins",
        0x2E => "Del",
        b'0'..=b'9' | b'A'..=b'Z' => return character_label(vk),
        0x60..=0x69 => return NUMPAD.get(usize::from(vk - 0x60)).copied(),
        0x6A => "Num*",
        0x6B => "Num+",
        0x6D => "Num-",
        0x6E => "Num.",
        0x6F => "Num/",
        0x70..=0x7B => return FUNCTION.get(usize::from(vk - 0x70)).copied(),
        _ => return None,
    })
}

/// What a key cap shows for `key`. A key by its place shows the letter or
/// digit `printed` says the layout prints there (on AZERTY the key that walks
/// forward shows Z), else its US QWERTY one.
fn key_label(key: Key, printed: &dyn Fn(u32) -> Option<u8>) -> Option<&'static str> {
    match key {
        Key::Vk(vk) => vk_label(vk),
        Key::Place(scan) => character_label(printed(scan).or_else(|| letter_at(scan))?),
        Key::Mouse(MB_LEFT) => Some("LMB"),
        Key::Mouse(MB_RIGHT) => Some("RMB"),
        Key::Mouse(MB_MIDDLE) => Some("MMB"),
        Key::Mouse(MB_X1) => Some("M4"),
        Key::Mouse(MB_X2) => Some("M5"),
        Key::Mouse(_) => None,
    }
}

/// Each control's labels from its keys (`bound`, first choice first): the
/// keys that have one, without repeats.
fn labels(
    bound: &[(PadControl, Vec<Key>)],
    printed: &dyn Fn(u32) -> Option<u8>,
) -> Vec<(PadControl, Vec<&'static str>)> {
    bound
        .iter()
        .map(|(control, keys)| {
            let mut names: Vec<&'static str> = Vec::new();
            for name in keys.iter().filter_map(|&key| key_label(key, printed)) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            (*control, names)
        })
        .collect()
}

/// The letter or digit the host's layout prints at a scan code's place.
fn printed(scan: u32) -> Option<u8> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VSC_TO_VK, MapVirtualKeyW};
    // SAFETY: a query of the keyboard layout.
    let vk = unsafe { MapVirtualKeyW(scan, MAPVK_VSC_TO_VK) };
    u8::try_from(vk)
        .ok()
        .filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// The label each of `controls` shows: its first label every character of
/// which `has` a glyph. `None` when one of them has none.
fn chosen(
    labels: &Labels,
    controls: &[PadControl],
    has: &dyn Fn(&str) -> bool,
) -> Option<Vec<&'static str>> {
    controls
        .iter()
        .map(|control| {
            labels
                .iter()
                .filter(|(of, _)| of == control)
                .flat_map(|(_, names)| names.iter().copied())
                .find(|name| has(name))
        })
        .collect()
}

/// The key cap: a rounded square, clockwise.
fn cap() -> Contour {
    let (low, high) = (CAP_MARGIN_TWIPS, CELL_TWIPS - CAP_MARGIN_TWIPS);
    let (near, far) = (low + CAP_RADIUS_TWIPS, high - CAP_RADIUS_TWIPS);
    let point = |x, y| Point { x, y };
    let corner = |cx, cy, x, y| Edge::Curve {
        control: point(cx, cy),
        to: point(x, y),
    };
    Contour {
        start: point(near, low),
        edges: vec![
            Edge::Line(point(far, low)),
            corner(high, low, high, near),
            Edge::Line(point(high, far)),
            corner(high, high, far, high),
            Edge::Line(point(near, high)),
            corner(low, high, low, far),
            Edge::Line(point(low, near)),
            corner(low, low, near, low),
        ],
    }
}

/// The labels of `keys` placed in the cell, from `glyphs`: in one row, or
/// in two rows of two keys for four. `None` when a character has no glyph.
fn label(keys: &[&str], glyphs: &HashMap<char, Glyph>) -> Option<Vec<Contour>> {
    let rows: Vec<String> = if keys.len() == 4 {
        keys.chunks(2).map(<[&str]>::concat).collect()
    } else {
        vec![keys.concat()]
    };
    // Each row's contours, x from the row's start, y down from the first
    // row's baseline.
    let mut placed: Vec<Vec<Contour<EmPoint>>> = Vec::new();
    let mut down = 0.0;
    for row in rows {
        let mut contours = Vec::new();
        let mut pen = 0.0;
        for character in row.chars() {
            let glyph = glyphs.get(&character)?;
            let place = |[x, y]: EmPoint| [x + pen, down - y];
            contours.extend(glyph.contours.iter().map(|contour| contour.map(place)));
            pen += glyph.advance_ems;
        }
        placed.push(contours);
        down += ROW_EMS;
    }
    let extent = |contours: &[Contour<EmPoint>], axis: usize| {
        contours
            .iter()
            .flat_map(Contour::points)
            .fold((f64::MAX, f64::MIN), |(low, high), point| {
                (low.min(point[axis]), high.max(point[axis]))
            })
    };
    let widths: Vec<(f64, f64)> = placed.iter().map(|row| extent(row, 0)).collect();
    let heights: Vec<(f64, f64)> = placed.iter().map(|row| extent(row, 1)).collect();
    let widest = widths
        .iter()
        .map(|(low, high)| high - low)
        .fold(0.0, f64::max);
    let tallest_row = heights
        .iter()
        .map(|(low, high)| high - low)
        .fold(0.0, f64::max);
    let (top, bottom) = heights
        .iter()
        .fold((f64::MAX, f64::MIN), |(low, high), &(a, b)| {
            (low.min(a), high.max(b))
        });
    if !(widest > 0.0 && tallest_row > 0.0) {
        return None;
    }
    let room = f64::from(CELL_TWIPS - 2 * LABEL_MARGIN_TWIPS);
    let scale = (room / widest)
        .min(room / (bottom - top))
        .min(TALLEST_ROW_TWIPS / tallest_row);
    let middle = f64::from(CELL_TWIPS) / 2.0;
    let mut contours = Vec::new();
    for (row, (low, high)) in placed.iter().zip(&widths) {
        // Inside the cell by construction, so the conversion keeps the value.
        let twips = |[x, y]: EmPoint| Point {
            x: (middle + (x - (low + high) / 2.0) * scale).round() as i32,
            y: (middle + (y - (top + bottom) / 2.0) * scale).round() as i32,
        };
        contours.extend(row.iter().map(|contour| contour.map(twips)));
    }
    Some(contours)
}

/// The icon number a class name ends in, after its last `_`.
fn icon_number(name: &[u8]) -> Option<u32> {
    let digits = name.get(name.iter().rposition(|&byte| byte == b'_')? + 1..)?;
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// The shapes a sprite places, back to front, when it is one still frame of
/// placements; `None` when it changes over time or masks.
fn still_shapes(sprite: &Sprite) -> Option<Vec<u16>> {
    let mut placed: Vec<(Depth, u16)> = sprite
        .placements
        .iter()
        .map(|placement| match placement.change {
            Change::Place(character) if placement.frame == 0 => Some((placement.depth, character)),
            Change::Place(_)
            | Change::Mask(_)
            | Change::Replace(_)
            | Change::Modify
            | Change::Remove
            | Change::Unread => None,
        })
        .collect::<Option<_>>()?;
    placed.sort_unstable();
    if placed.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return None;
    }
    Some(placed.into_iter().map(|(_, shape)| shape).collect())
}

/// The controls an icon number pictures.
fn controls(number: u32) -> Option<&'static [PadControl]> {
    ICONS
        .iter()
        .find(|(known, _)| *known == number)
        .map(|(_, controls)| *controls)
}

/// How many times each character is placed, anywhere in a movie. `None`
/// when a placement does not say what it places.
fn uses(sprites: &[Sprite], timeline: &[Placement]) -> Option<HashMap<u16, u32>> {
    let mut uses = HashMap::new();
    let placements = sprites
        .iter()
        .flat_map(|sprite| &sprite.placements)
        .chain(timeline);
    for placement in placements {
        match placement.change {
            Change::Place(character) | Change::Mask(character) | Change::Replace(character) => {
                *uses.entry(character).or_insert(0) += 1;
            }
            Change::Modify | Change::Remove => {}
            Change::Unread => return None,
        }
    }
    Some(uses)
}

/// Why a movie was not redrawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    /// It is not the icon movie.
    NotIconMovie,
    /// It is the icon movie, but it places something this module cannot read.
    Unreadable,
    /// It is the icon movie, but no icon of it could be drawn: a glyph is
    /// missing, or a shape is drawn elsewhere too.
    NothingDrawn,
}

/// The icon movie, read: the movie, and each icon that may be drawn anew,
/// as its number and its shapes back to front. An icon is left out when a
/// shape of it is drawn elsewhere too, or is not one shape this module
/// writes.
struct Icons<'a> {
    movie: Movie<'a>,
    icons: Vec<(u32, Vec<u16>)>,
}

/// Reads `movie` as the icon movie.
fn read_icons(movie: &[u8]) -> Result<Icons<'_>, Refusal> {
    let movie = Movie::parse(movie).ok_or(Refusal::NotIconMovie)?;
    // The class table first: it alone tells most movies apart. The first
    // class of each known number names that icon's sprite.
    let mut numbers = HashSet::new();
    let mut wanted: HashMap<u16, u32> = HashMap::new();
    for (sprite, name) in movie.classes().ok_or(Refusal::NotIconMovie)? {
        let Some(number) = icon_number(name).filter(|&n| controls(n).is_some()) else {
            continue;
        };
        if numbers.insert(number) {
            wanted.entry(sprite).or_insert(number);
        }
    }
    let has_icon = |button: PadControl| {
        ICONS
            .iter()
            .any(|&(number, controls)| controls == [button] && numbers.contains(&number))
    };
    if numbers.len() < FEWEST_ICONS || !FACE_BUTTONS.into_iter().all(has_icon) {
        return Err(Refusal::NotIconMovie);
    }
    if movie.defines_buttons() {
        return Err(Refusal::Unreadable);
    }
    let sprites = movie.sprites().ok_or(Refusal::Unreadable)?;
    let timeline = movie.timeline().ok_or(Refusal::Unreadable)?;
    let uses = uses(&sprites, &timeline).ok_or(Refusal::Unreadable)?;
    let mut icons: Vec<(u32, Vec<u16>)> = sprites
        .iter()
        .filter_map(|sprite| Some((wanted.remove(&sprite.id)?, still_shapes(sprite)?)))
        .collect();
    if icons.iter().filter(|(_, shapes)| shapes.len() >= 2).count() < FEWEST_ICONS {
        return Err(Refusal::NotIconMovie);
    }
    let definitions = movie.shape_counts();
    icons.retain(|(_, shapes)| {
        shapes
            .iter()
            .all(|shape| uses.get(shape) == Some(&1) && definitions.get(shape) == Some(&1))
    });
    Ok(Icons { movie, icons })
}

/// `movie` with each known icon drawn as a key cap, labelled from `labels`
/// with `glyph`'s outlines.
fn key_caps(
    movie: &[u8],
    labels: &Labels,
    glyph: &dyn Fn(char) -> Option<Glyph>,
) -> Result<Vec<u8>, Refusal> {
    let Icons { movie, icons } = read_icons(movie)?;
    // The font is asked for each character once.
    let mut asked = HashSet::new();
    let mut glyphs: HashMap<char, Glyph> = HashMap::new();
    for character in labels
        .iter()
        .flat_map(|(_, names)| names.iter().copied())
        .flat_map(str::chars)
    {
        if asked.insert(character)
            && let Some(found) = glyph(character)
        {
            glyphs.insert(character, found);
        }
    }
    let has = |name: &str| name.chars().all(|c| glyphs.contains_key(&c));
    let mut bodies = Vec::new();
    for (number, shapes) in &icons {
        // The back shape becomes the cap, the next one the label, and any
        // further ones nothing.
        let [back, front, rest @ ..] = shapes.as_slice() else {
            continue;
        };
        let Some(keys) = controls(*number).and_then(|controls| chosen(labels, controls, &has))
        else {
            continue;
        };
        let Some(label) = label(&keys, &glyphs).and_then(|label| gfx::shape(*front, BLACK, &label))
        else {
            continue;
        };
        // Fill style 0, as the title's own shapes have it: with the cap's
        // colour as style 1, the first screen stayed black in one run
        // (upstream).
        bodies.push(gfx::shape(*back, WHITE, &[cap()]).ok_or(Refusal::Unreadable)?);
        bodies.push(label);
        for &shape in rest {
            bodies.push(gfx::shape(shape, BLACK, &[]).ok_or(Refusal::Unreadable)?);
        }
    }
    if bodies.is_empty() {
        return Err(Refusal::NothingDrawn);
    }
    movie.replace_shapes(&bodies).ok_or(Refusal::Unreadable)
}

/// Whether a host pad answers XInput at start.
fn host_pad() -> bool {
    use windows_sys::Win32::UI::Input::XboxController::{XINPUT_STATE, XInputGetState};
    (0..4u32).any(|slot| {
        let mut state = XINPUT_STATE::default();
        // SAFETY: room for the state.
        unsafe { XInputGetState(slot, &mut state) == 0 }
    })
}

/// Places the key-cap prompts when asked (see the module): with
/// `VICTORY_KBM_GTA=1`, on the retail build, unless `VICTORY_PROMPTS=xbox`
/// or (`auto`) a host pad is connected now. Reads `controls.ini` for the
/// labels.
///
/// # Safety
///
/// `base` is the mapped title image of `size` bytes, relocated, and none of
/// its code runs yet.
pub unsafe fn install_if_asked(base: usize, size: usize, retail: bool) {
    if !super::kbm() {
        return;
    }
    let value = std::env::var("VICTORY_PROMPTS").ok();
    let choice = asked(value.as_deref()).unwrap_or_else(|value| {
        tracing::warn!(
            value = %value,
            "VICTORY_PROMPTS is not auto, keyboard or xbox (no PlayStation symbols here); auto"
        );
        Asked::Auto
    });
    match choice {
        Asked::Xbox => {
            tracing::info!("prompts: the title's own button pictures (VICTORY_PROMPTS=xbox)");
            return;
        }
        Asked::Auto if host_pad() => {
            tracing::info!(
                "prompts: a host pad is connected at start: the title's own button pictures (VICTORY_PROMPTS=keyboard draws key caps anyway)"
            );
            return;
        }
        Asked::Auto | Asked::Keys => {}
    }
    if !retail {
        tracing::warn!(
            "prompts: the title build is not the one the hook's offsets are for: the title's own button pictures"
        );
        return;
    }
    let labels = labels(&super::controls::current().prompt_keys(), &printed);
    let shown: Vec<String> = labels
        .iter()
        .map(|(control, names)| format!("{control:?} {}", names.first().copied().unwrap_or("-")))
        .collect();
    if LABELS.set(labels).is_err() {
        return;
    }
    // SAFETY: the caller's promise.
    match unsafe { hook::install(base, size) } {
        Ok(()) => tracing::info!(
            labels = %shown.join(", "),
            "prompts: key caps from controls.ini in place of the Xbox button pictures (VICTORY_PROMPTS)"
        ),
        Err(why) => tracing::warn!(
            why,
            "prompts: hook not placed: the title's own button pictures"
        ),
    }
}

/// Hand-built movies for the tests of this module and of [`hook`].
#[cfg(test)]
mod fixtures {
    use super::ICONS;

    pub(super) const END: u16 = 0;
    pub(super) const SHOW_FRAME: u16 = 1;
    pub(super) const PLACE_OBJECT_2: u16 = 26;
    pub(super) const DEFINE_SHAPE_3: u16 = 32;
    pub(super) const DEFINE_SPRITE: u16 = 39;
    pub(super) const PLACE_OBJECT_3: u16 = 70;
    pub(super) const SYMBOL_CLASS: u16 = 76;

    /// The first sprite id the fixtures give.
    pub(super) const FIRST_SPRITE: u16 = 60_000;

    pub(super) fn tag(code: u16, body: &[u8]) -> Vec<u8> {
        let mut bytes = ((code << 6) | 0x3F).to_le_bytes().to_vec();
        bytes.extend(u32::try_from(body.len()).unwrap().to_le_bytes());
        bytes.extend(body);
        bytes
    }

    /// A placement of `shape` at `depth`, with a matrix.
    pub(super) fn place(depth: u16, shape: u16) -> Vec<u8> {
        let mut body = vec![0b110];
        body.extend(depth.to_le_bytes());
        body.extend(shape.to_le_bytes());
        tag(PLACE_OBJECT_2, &body)
    }

    /// A placement of `shape` at `depth` as a mask over deeper ones.
    pub(super) fn mask(depth: u16, shape: u16) -> Vec<u8> {
        let mut body = vec![0x46];
        body.extend(depth.to_le_bytes());
        body.extend(shape.to_le_bytes());
        tag(PLACE_OBJECT_2, &body)
    }

    /// The body a hand-built movie gives the shape `id`.
    pub(super) fn picture(id: u16) -> Vec<u8> {
        [id.to_le_bytes(), [0xAB, 0xCD]].concat()
    }

    /// A movie of `shapes`, then sprites of their own tags, then a class
    /// table naming characters.
    pub(super) fn movie(
        shapes: &[u16],
        sprites: &[(u16, Vec<Vec<u8>>)],
        classes: &[(u16, String)],
    ) -> Vec<u8> {
        let mut bytes = b"GFX\x0b\0\0\0\0\0\0\x1e\x01\0".to_vec();
        for &shape in shapes {
            bytes.extend(tag(DEFINE_SHAPE_3, &picture(shape)));
        }
        for (id, own) in sprites {
            let mut body = [id.to_le_bytes(), [0, 0]].concat();
            body.extend(own.concat());
            body.extend(tag(END, &[]));
            bytes.extend(tag(DEFINE_SPRITE, &body));
        }
        let mut table = u16::try_from(classes.len()).unwrap().to_le_bytes().to_vec();
        for (id, name) in classes {
            table.extend(id.to_le_bytes());
            table.extend(name.bytes());
            table.push(0);
        }
        bytes.extend(tag(SYMBOL_CLASS, &table));
        bytes.extend(tag(END, &[]));
        let len = u32::try_from(bytes.len()).unwrap().to_le_bytes();
        bytes[4..8].copy_from_slice(&len);
        bytes
    }

    /// Every known icon with three shapes of its own, placed back to
    /// front: 100 times its number, and the two after it.
    pub(super) fn known_icons() -> Vec<(u32, Vec<u16>)> {
        ICONS
            .iter()
            .map(|&(number, _)| {
                let first = 100 * u16::try_from(number).unwrap();
                (number, vec![first, first + 1, first + 2])
            })
            .collect()
    }

    /// The parts of a movie, for a test to change before it is built.
    pub(super) struct Parts {
        pub(super) shapes: Vec<u16>,
        pub(super) sprites: Vec<(u16, Vec<Vec<u8>>)>,
        pub(super) classes: Vec<(u16, String)>,
    }

    impl Parts {
        pub(super) fn movie(&self) -> Vec<u8> {
            movie(&self.shapes, &self.sprites, &self.classes)
        }
    }

    /// The parts of a movie of `icons`, each a sprite placing its shapes at
    /// depths 1, 2 and so on, with a class named for its number.
    pub(super) fn parts(icons: &[(u32, Vec<u16>)]) -> Parts {
        let mut shapes: Vec<u16> = icons
            .iter()
            .flat_map(|(_, shapes)| shapes.clone())
            .collect();
        shapes.sort_unstable();
        shapes.dedup();
        let sprite = |index: usize| FIRST_SPRITE + u16::try_from(index).unwrap();
        let sprites = icons
            .iter()
            .enumerate()
            .map(|(index, (_, shapes))| {
                let placed = (1..).zip(shapes).map(|(depth, &shape)| place(depth, shape));
                (sprite(index), placed.collect())
            })
            .collect();
        let classes = icons
            .iter()
            .enumerate()
            .map(|(index, (number, _))| (sprite(index), format!("icon_{number}")))
            .collect();
        Parts {
            shapes,
            sprites,
            classes,
        }
    }

    pub(super) fn icon_movie(icons: &[(u32, Vec<u16>)]) -> Vec<u8> {
        parts(icons).movie()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use victory_formats::gfx::{Contour, Edge, Point};

    use super::super::controls::{Controls, Key, MB_LEFT, MB_MIDDLE, MB_X1, PadControl};
    use super::fixtures::{
        DEFINE_SHAPE_3, PLACE_OBJECT_3, SHOW_FRAME, icon_movie, known_icons, mask, parts, picture,
        place, tag,
    };
    use super::{
        Asked, Glyph, ICONS, Refusal, asked, controls, icon_number, key_caps, key_label, label,
        labels,
    };

    /// A label for every control: the D-pad's arrows, Enter for A and
    /// Backspace for B, letters for the others.
    fn every_control() -> Vec<(PadControl, Vec<&'static str>)> {
        use PadControl as C;
        vec![
            (C::Up, vec!["\u{2191}"]),
            (C::Down, vec!["\u{2193}"]),
            (C::Left, vec!["\u{2190}"]),
            (C::Right, vec!["\u{2192}"]),
            (C::A, vec!["\u{21B5}"]),
            (C::B, vec!["\u{232B}"]),
            (C::X, vec!["X"]),
            (C::Y, vec!["Y"]),
            (C::LeftShoulder, vec!["Tab"]),
            (C::RightShoulder, vec!["Q"]),
            (C::LeftTrigger, vec!["RMB"]),
            (C::RightTrigger, vec!["LMB"]),
            (C::LeftStick, vec!["Shift"]),
            (C::RightStick, vec!["C"]),
            (C::Menu, vec!["Esc"]),
            (C::View, vec!["V"]),
            (C::LeftStickUp, vec!["W"]),
            (C::LeftStickDown, vec!["S"]),
            (C::LeftStickLeft, vec!["A"]),
            (C::LeftStickRight, vec!["D"]),
            (C::RightStickUp, vec!["I"]),
            (C::RightStickDown, vec!["K"]),
            (C::RightStickLeft, vec!["J"]),
            (C::RightStickRight, vec!["L"]),
        ]
    }

    /// A square half an em wide on the baseline, clockwise with y up.
    fn square(_: char) -> Option<Glyph> {
        Some(Glyph {
            contours: vec![Contour {
                start: [0.0, 0.0],
                edges: [[0.0, 0.5], [0.5, 0.5], [0.5, 0.0], [0.0, 0.0]]
                    .map(Edge::Line)
                    .to_vec(),
            }],
            advance_ems: 0.6,
        })
    }

    /// A square glyph for each character of `text`.
    fn squares(text: &str) -> HashMap<char, Glyph> {
        text.chars()
            .filter_map(|character| Some((character, square(character)?)))
            .collect()
    }

    /// `movie` with `tag` as its first tag, after its 13-byte header.
    fn with_first_tag(movie: &[u8], tag: &[u8]) -> Vec<u8> {
        let mut bytes = [&movie[..13], tag, &movie[13..]].concat();
        let len = u32::try_from(bytes.len()).unwrap().to_le_bytes();
        bytes[4..8].copy_from_slice(&len);
        bytes
    }

    /// The tags of a fixture movie (all with long headers) after its
    /// 13-byte header: code and body.
    fn fixture_tags(movie: &[u8]) -> Vec<(u16, &[u8])> {
        let mut found = Vec::new();
        let mut at = 13;
        while at < movie.len() {
            let code = u16::from_le_bytes([movie[at], movie[at + 1]]) >> 6;
            let len = u32::from_le_bytes(movie[at + 2..at + 6].try_into().unwrap());
            let end = at + 6 + usize::try_from(len).unwrap();
            found.push((code, &movie[at + 6..end]));
            at = end;
        }
        found
    }

    /// The body of each shape tag of a fixture movie, by the shape's id.
    fn shape_bodies(movie: &[u8]) -> Vec<(u16, &[u8])> {
        fixture_tags(movie)
            .into_iter()
            .filter(|&(code, _)| code == DEFINE_SHAPE_3)
            .map(|(_, body)| (u16::from_le_bytes([body[0], body[1]]), body))
            .collect()
    }

    /// The fill a written shape has, after its id and 7 bytes of bounds.
    fn fill(body: &[u8]) -> &[u8] {
        &body[9..17]
    }

    const WHITE_FILL: [u8; 8] = [1, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0x10];
    const BLACK_FILL: [u8; 8] = [1, 0, 0, 0, 0, 0xFF, 0, 0x10];

    /// Checks that the shapes `redrawn` names were drawn anew and every
    /// other shape kept the fixtures' picture.
    fn redrawn_only(movie: &[u8], redrawn: impl Fn(u16) -> bool) {
        for (id, body) in shape_bodies(movie) {
            assert_eq!(body != picture(id), redrawn(id), "{id}");
        }
    }

    /// The key caps of `movie` with every control labelled.
    fn caps(movie: &[u8], glyph: &dyn Fn(char) -> Option<Glyph>) -> Result<Vec<u8>, Refusal> {
        key_caps(movie, &every_control(), glyph)
    }

    #[test]
    fn every_known_icon_becomes_a_white_cap_under_a_black_label() {
        let mut icons = known_icons();
        // An icon whose number is not a gamepad control keeps its picture.
        icons.push((3, vec![1, 2]));
        let original = icon_movie(&icons);

        let redrawn = caps(&original, &square).unwrap();

        let bodies = shape_bodies(&redrawn);
        assert_eq!(bodies.len(), 3 * ICONS.len() + 2);
        for (id, body) in bodies {
            let empty = [
                &id.to_le_bytes()[..],
                &[0x08, 0x00, 1, 0, 0, 0, 0, 0xFF, 0, 0x10, 0x00],
            ]
            .concat();
            match (id < 100, id % 100) {
                (true, _) => assert_eq!(body, picture(id), "{id}"),
                (false, 0) => assert_eq!(fill(body), WHITE_FILL, "{id}"),
                (false, 1) => assert_eq!(fill(body), BLACK_FILL, "{id}"),
                (false, _) => assert_eq!(body, empty, "{id}"),
            }
        }
        assert_eq!(
            redrawn[4..8],
            u32::try_from(redrawn.len()).unwrap().to_le_bytes()
        );
        // Sprites, classes and the end tag are as they were.
        let others = |movie| {
            fixture_tags(movie)
                .into_iter()
                .filter(|&(code, _)| code != DEFINE_SHAPE_3)
                .map(|(code, body)| (code, body.to_vec()))
                .collect::<Vec<_>>()
        };
        assert_eq!(others(&redrawn), others(&original));
    }

    #[test]
    fn a_movie_with_few_known_icons_is_not_the_icon_movie() {
        // 19 known numbers, the face buttons among them.
        let mut icons = known_icons();
        icons.retain(|&(number, _)| number >= 21);
        icons.truncate(19);
        icons.push((3, vec![1, 2]));

        assert_eq!(
            caps(&icon_movie(&icons), &square),
            Err(Refusal::NotIconMovie)
        );
        assert_eq!(caps(b"GFX", &square), Err(Refusal::NotIconMovie));
    }

    #[test]
    fn a_movie_with_few_icons_of_two_shapes_is_not_the_icon_movie() {
        // Every number is known, but each icon is a single shape.
        let icons: Vec<(u32, Vec<u16>)> = known_icons()
            .into_iter()
            .map(|(number, shapes)| (number, shapes[..1].to_vec()))
            .collect();

        assert_eq!(
            caps(&icon_movie(&icons), &square),
            Err(Refusal::NotIconMovie)
        );
    }

    #[test]
    fn a_movie_with_a_button_leaves_its_icons_alone() {
        // A button's records name characters too.
        let button = tag(34, &[1, 0, 0, 0, 0, 0]);
        let movie = with_first_tag(&icon_movie(&known_icons()), &button);

        assert_eq!(caps(&movie, &square), Err(Refusal::Unreadable));
    }

    #[test]
    fn a_movie_without_the_face_buttons_is_not_the_icon_movie() {
        let mut icons = known_icons();
        icons.retain(|&(number, _)| number != 33);

        assert_eq!(
            caps(&icon_movie(&icons), &square),
            Err(Refusal::NotIconMovie)
        );
    }

    #[test]
    fn a_movie_where_no_icon_can_be_drawn_is_left_alone() {
        assert_eq!(
            caps(&icon_movie(&known_icons()), &|_| None),
            Err(Refusal::NothingDrawn)
        );
        // Nor where no control has a key.
        assert_eq!(
            key_caps(&icon_movie(&known_icons()), &[], &square),
            Err(Refusal::NothingDrawn)
        );
    }

    #[test]
    fn many_classes_and_sprites_are_looked_up_once_each() {
        // Classes that each named every sprite would take minutes here.
        let mut parts = parts(&known_icons());
        for id in 1..=59_999u16 {
            parts.classes.push((id, "extra_4".to_owned()));
            parts.sprites.push((id, Vec::new()));
        }

        let movie = parts.movie();

        let started = Instant::now();
        let redrawn = caps(&movie, &square);

        assert!(redrawn.is_ok());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn an_icon_that_shares_a_shape_with_any_sprite_keeps_its_picture() {
        let mut parts = parts(&known_icons());
        // A sprite with no class draws icon 4's back shape too.
        parts.sprites.push((100, vec![place(1, 400)]));

        let redrawn = caps(&parts.movie(), &square).unwrap();

        redrawn_only(&redrawn, |id| id / 100 != 4);
    }

    #[test]
    fn an_icon_placing_something_other_than_a_shape_keeps_its_picture() {
        let mut parts = parts(&known_icons());
        // Icon 4's label is no shape of the movie.
        parts.shapes.retain(|&shape| shape != 401);

        let redrawn = caps(&parts.movie(), &square).unwrap();

        redrawn_only(&redrawn, |id| id / 100 != 4);
    }

    #[test]
    fn an_icon_whose_shape_is_defined_twice_keeps_its_picture() {
        let mut parts = parts(&known_icons());
        parts.shapes.push(400);

        let redrawn = caps(&parts.movie(), &square).unwrap();

        redrawn_only(&redrawn, |id| id / 100 != 4);
    }

    #[test]
    fn an_icon_with_a_mask_keeps_its_picture() {
        let mut parts = parts(&known_icons());
        parts.sprites[0].1[2] = mask(3, 402);

        let redrawn = caps(&parts.movie(), &square).unwrap();

        redrawn_only(&redrawn, |id| id / 100 != 4);
    }

    #[test]
    fn the_back_shape_is_found_by_depth_not_by_tag_order_or_id() {
        let icons = known_icons();
        let mut parts = parts(&icons);
        // Every icon places its shapes in id order, at depths 3, 2 and 1.
        for ((_, own), (_, shapes)) in parts.sprites.iter_mut().zip(&icons) {
            *own = (1..=3)
                .rev()
                .zip(shapes)
                .map(|(depth, &shape)| place(depth, shape))
                .collect();
        }

        let redrawn = caps(&parts.movie(), &square).unwrap();

        for (id, body) in shape_bodies(&redrawn) {
            match id % 100 {
                2 => assert_eq!(fill(body), WHITE_FILL, "{id}"),
                1 => assert_eq!(fill(body), BLACK_FILL, "{id}"),
                _ => assert_eq!(body.len(), 13, "{id}"),
            }
        }
    }

    #[test]
    fn an_icon_that_changes_over_frames_keeps_its_picture() {
        let mut parts = parts(&known_icons());
        // Icon 4 places its last shape in a second frame.
        parts.sprites[0].1.insert(2, tag(SHOW_FRAME, &[]));

        let redrawn = caps(&parts.movie(), &square).unwrap();

        redrawn_only(&redrawn, |id| id / 100 != 4);
    }

    #[test]
    fn a_placement_that_cannot_be_read_leaves_the_movie_alone() {
        let mut parts = parts(&known_icons());
        parts
            .sprites
            .push((100, vec![tag(PLACE_OBJECT_3, &[0, 0, 1, 0])]));

        assert_eq!(caps(&parts.movie(), &square), Err(Refusal::Unreadable));
    }

    #[test]
    fn a_second_icon_with_a_number_keeps_its_picture() {
        let mut icons = known_icons();
        icons.push((30, vec![1, 2]));

        let redrawn = caps(&icon_movie(&icons), &square).unwrap();

        redrawn_only(&redrawn, |id| id >= 100);
    }

    /// `square` for every character but the arrows.
    fn no_arrows(character: char) -> Option<Glyph> {
        if ('\u{2190}'..='\u{2193}').contains(&character) {
            None
        } else {
            square(character)
        }
    }

    #[test]
    fn an_icon_whose_key_has_no_glyph_keeps_its_picture() {
        let redrawn = caps(&icon_movie(&known_icons()), &no_arrows).unwrap();

        // Icons 4 to 11 are the direction pad's, on the arrow keys.
        redrawn_only(&redrawn, |id| !(4..=11).contains(&(id / 100)));
    }

    #[test]
    fn a_control_falls_back_to_its_next_key_with_glyphs() {
        let mut labels = every_control();
        labels[0].1 = vec!["\u{2191}", "T"];

        let redrawn = key_caps(&icon_movie(&known_icons()), &labels, &no_arrows).unwrap();

        // Up alone (icon 4) is drawn, with T; the icons of several D-pad
        // directions still lack one.
        redrawn_only(&redrawn, |id| !(5..=11).contains(&(id / 100)));
    }

    #[test]
    fn each_character_is_asked_for_once() {
        let asked = Cell::new(0);
        let counting = |character| {
            asked.set(asked.get() + 1);
            square(character)
        };

        caps(&icon_movie(&known_icons()), &counting).unwrap();

        // Arrows 4, Enter and Backspace 2, and the 26 characters of X Y Tab
        // Q RMB LMB Shift C Esc V W S A D I K J L.
        assert_eq!(asked.get(), 32);
    }

    #[test]
    fn classic_pc_names_each_control_by_its_keys() {
        use PadControl as C;
        let us = labels(&Controls::default().prompt_keys(), &|_: u32| None::<u8>);
        let of = |control: PadControl| {
            us.iter()
                .find(|(c, _)| *c == control)
                .map(|(_, names)| names.clone())
                .unwrap_or_default()
        };
        assert_eq!(of(C::A), ["Space", "\u{21B5}"]);
        assert_eq!(of(C::B), ["Ctrl", "\u{232B}"]);
        assert_eq!(of(C::X), ["B"]);
        assert_eq!(of(C::Y), ["F", "E"]);
        assert_eq!(of(C::Up), ["\u{2191}", "T", "1"]);
        assert_eq!(of(C::Right), ["\u{2192}", "4"]);
        assert_eq!(of(C::LeftShoulder), ["Tab", "M4"]);
        // The middle button is cover's (RB), not the right stick's press.
        assert_eq!(of(C::RightShoulder), ["Q", "MMB", "M5"]);
        assert_eq!(of(C::RightStick), ["C"]);
        assert_eq!(of(C::LeftStick), ["Shift"]);
        assert_eq!(of(C::LeftTrigger), ["RMB", "Z"]);
        assert_eq!(of(C::RightTrigger), ["LMB", "X"]);
        assert_eq!(of(C::Menu), ["Esc", "P"]);
        assert_eq!(of(C::View), ["V", "M"]);
        assert_eq!(of(C::LeftStickUp), ["W"]);
        assert_eq!(of(C::LeftStickLeft), ["A"]);
        assert!(of(C::RightStickUp).is_empty());

        // A French layout prints Z above S and Q at A's place.
        let azerty = |scan: u32| match scan {
            0x11 => Some(b'Z'),
            0x1E => Some(b'Q'),
            0x10 => Some(b'A'),
            0x2C => Some(b'W'),
            _ => None,
        };
        let fr = labels(&Controls::default().prompt_keys(), &azerty);
        let first = |control: PadControl| {
            fr.iter()
                .find(|(c, _)| *c == control)
                .and_then(|(_, names)| names.first().copied())
        };
        assert_eq!(first(C::LeftStickUp), Some("Z"));
        assert_eq!(first(C::LeftStickLeft), Some("Q"));
        assert_eq!(first(C::RightShoulder), Some("A"));
    }

    #[test]
    fn a_file_rebinds_the_labels() {
        use PadControl as C;
        let parsed = Controls::parse("shoot_key = MOUSE1\naim_key = none\njump = MOUSE4\n");
        let us = labels(&parsed.controls.prompt_keys(), &|_: u32| None::<u8>);
        let of = |control: PadControl| {
            us.iter()
                .find(|(c, _)| *c == control)
                .map(|(_, names)| names.clone())
                .unwrap_or_default()
        };
        assert_eq!(of(C::RightTrigger), ["LMB"]);
        assert_eq!(of(C::LeftTrigger), ["RMB"]);
        assert_eq!(of(C::X), ["M4"]);
        // The side button is the jump's now, not the left shoulder's.
        assert_eq!(of(C::LeftShoulder), ["Tab"]);
    }

    #[test]
    fn keys_have_labels() {
        let us = |_: u32| None::<u8>;
        assert_eq!(key_label(Key::Vk(0x1B), &us), Some("Esc"));
        assert_eq!(key_label(Key::Vk(0x0D), &us), Some("\u{21B5}"));
        assert_eq!(key_label(Key::Vk(0x08), &us), Some("\u{232B}"));
        assert_eq!(key_label(Key::Vk(0xA1), &us), Some("Shift"));
        assert_eq!(key_label(Key::Vk(0x70), &us), Some("F1"));
        assert_eq!(key_label(Key::Vk(0x7B), &us), Some("F12"));
        assert_eq!(key_label(Key::Vk(0x67), &us), Some("Num7"));
        assert_eq!(key_label(Key::Vk(0x6B), &us), Some("Num+"));
        assert_eq!(key_label(Key::Vk(b'Q'), &us), Some("Q"));
        assert_eq!(key_label(Key::Vk(0xC0), &us), None);
        assert_eq!(key_label(Key::Place(0x11), &us), Some("W"));
        assert_eq!(key_label(Key::Place(0x02), &us), Some("1"));
        assert_eq!(key_label(Key::Place(0x01), &us), None);
        assert_eq!(key_label(Key::Mouse(MB_LEFT), &us), Some("LMB"));
        assert_eq!(key_label(Key::Mouse(MB_MIDDLE), &us), Some("MMB"));
        assert_eq!(key_label(Key::Mouse(MB_X1), &us), Some("M4"));
        assert_eq!(key_label(Key::Mouse(1 << 9), &us), None);
    }

    #[test]
    fn the_switch_reads_larps_words() {
        assert_eq!(asked(None), Ok(Asked::Auto));
        assert_eq!(asked(Some(" ")), Ok(Asked::Auto));
        assert_eq!(asked(Some("auto")), Ok(Asked::Auto));
        assert_eq!(asked(Some("Keyboard")), Ok(Asked::Keys));
        assert_eq!(asked(Some("keys")), Ok(Asked::Keys));
        assert_eq!(asked(Some("kb")), Ok(Asked::Keys));
        assert_eq!(asked(Some("XBOX")), Ok(Asked::Xbox));
        assert_eq!(asked(Some("playstation")), Err("playstation".to_owned()));
    }

    #[test]
    fn the_icons_name_their_controls() {
        assert_eq!(controls(30), Some(&[PadControl::A][..]));
        assert_eq!(controls(31), Some(&[PadControl::B][..]));
        assert_eq!(controls(3), None);
    }

    fn line(x: i32, y: i32) -> Edge {
        Edge::Line(Point { x, y })
    }

    #[test]
    fn one_character_is_centred_at_the_tallest_size() {
        // Half an em drawn 640 twips tall, around the middle of a 1280-twip
        // cell.
        assert_eq!(
            label(&["A"], &squares("A")),
            Some(vec![Contour {
                start: Point { x: 320, y: 960 },
                edges: vec![
                    line(320, 320),
                    line(960, 320),
                    line(960, 960),
                    line(320, 960)
                ],
            }])
        );
    }

    #[test]
    fn four_keys_are_set_in_two_rows_inside_the_margin() {
        let contours = label(&["A", "B", "C", "D"], &squares("ABCD")).unwrap();

        // 1.55 ems of height fill the 780 twips between the margins.
        let starts: Vec<Point> = contours.iter().map(|contour| contour.start).collect();
        assert_eq!(
            starts,
            [
                Point { x: 363, y: 502 },
                Point { x: 665, y: 502 },
                Point { x: 363, y: 1030 },
                Point { x: 665, y: 1030 },
            ]
        );
        assert_eq!(
            contours[0].edges,
            [
                line(363, 250),
                line(615, 250),
                line(615, 502),
                line(363, 502)
            ]
        );
    }

    #[test]
    fn two_keys_of_four_characters_stay_in_one_row() {
        let contours = label(&["Esc", "\u{21B5}"], &squares("Esc\u{21B5}")).unwrap();

        assert_eq!(contours.len(), 4);
        assert!(
            contours
                .iter()
                .all(|contour| contour.start.y == contours[0].start.y)
        );
    }

    #[test]
    fn a_label_with_a_character_without_a_glyph_is_not_drawn() {
        assert_eq!(label(&["A", "B"], &squares("A")), None);
        assert_eq!(label(&[], &squares("A")), None);
    }

    #[test]
    fn a_class_name_gives_the_number_after_its_last_underscore() {
        assert_eq!(icon_number(b"icon_12"), Some(12));
        assert_eq!(icon_number(b"a_b_7"), Some(7));
        assert_eq!(icon_number(b"7"), None);
        assert_eq!(icon_number(b"icon_"), None);
        assert_eq!(icon_number(b"icon_1a"), None);
        assert_eq!(icon_number(b""), None);
        assert_eq!(icon_number(b"icon_99999999999"), None);
    }
}
