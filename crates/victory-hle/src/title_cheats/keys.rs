//! The keys: hold Ctrl and Alt (either side) and press a digit
//! of the top row, Shift with it for a key's second cheat; or one of the
//! two keys left of Backspace for the field of view. Taken only while
//! one of our windows is in front. While Ctrl and Alt are both held the
//! game sees no keys at all (`modules::gameinput`), so a chord never reaches
//! its own bindings.
//!
//! Ctrl+Alt+F-keys are left alone: on Linux they switch virtual terminals.
//! The digits are taken by their virtual keys, which Windows and Wine give
//! the top row by place whatever the layout (AZERTY's `&`/`1` key is `1`);
//! other keys by their place (scan code), through the virtual key the
//! layout gives that place.

use std::time::Duration;

use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MAPVK_VSC_TO_VK, MapVirtualKeyW, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::Cheat;
use super::freecam::FovStep;

/// The digit keys' virtual keys, in the order of [`KEYS`].
const DIGITS: [u8; 10] = *b"1234567890";

/// What each digit asks for (1 to 9, then 0), and with Shift held. A
/// toggle's value here is a placeholder: the key turns it the other way.
const KEYS: [(Cheat, Option<Cheat>); 10] = [
    (
        Cheat::Invincible(true),
        Some(Cheat::VehicleInvincible(true)),
    ),
    (Cheat::InfiniteAmmo(true), Some(Cheat::FreeCam(true))),
    (Cheat::NeverWanted(true), None),
    (Cheat::ClearWanted, None),
    (Cheat::TeleportWaypoint, Some(Cheat::TeleportToFreeCam)),
    (Cheat::HourForward, Some(Cheat::HourBack)),
    (Cheat::NextWeather, Some(Cheat::DynamicWeather)),
    (Cheat::FreezeClock(true), None),
    (Cheat::Heal, None),
    (Cheat::RepairVehicle, None),
];

/// The two keys left of Backspace, by place (scan code): minus and equals
/// on a QWERTY keyboard, `)` and `=` on an AZERTY one. With Ctrl+Alt: the
/// field of view narrower and wider (Shift: the game's own); while the free
/// camera flies: its speed halved and doubled.
pub(super) const PLACE_MINUS: u32 = 0x0c;
pub(super) const PLACE_EQUALS: u32 = 0x0d;

/// How often the keys are looked at.
const POLL: Duration = Duration::from_millis(15);

pub(super) fn held(vk: u16) -> bool {
    // SAFETY: a plain query.
    let state = unsafe { GetAsyncKeyState(i32::from(vk)) };
    state < 0
}

/// Whether the key at `place` (a scan code) is held, whatever the layout.
pub(super) fn held_at(place: u32) -> bool {
    // SAFETY: a plain query.
    let vk = unsafe { MapVirtualKeyW(place, MAPVK_VSC_TO_VK) };
    vk != 0 && u16::try_from(vk).is_ok_and(held)
}

/// The window in front is one of our process's (the game's).
fn focused() -> bool {
    let mut process = 0;
    // SAFETY: plain queries; a null window gives process 0.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut process);
        process == GetCurrentProcessId()
    }
}

/// Ctrl and Alt are held with the game in front, the cheats running: the
/// game is shown no keys meanwhile.
pub(crate) fn chord_held() -> bool {
    super::running() && held(VK_CONTROL) && held(VK_MENU) && focused()
}

/// The keys as the log says them, e.g. `Ctrl+Alt+6 clock +1 hour, Ctrl+Alt+Shift+6 ...`.
pub(super) fn describe() -> String {
    let mut all = Vec::new();
    for (digit, (plain, shifted)) in DIGITS.iter().zip(KEYS) {
        all.push(format!("Ctrl+Alt+{} {}", char::from(*digit), plain.label()));
        if let Some(shifted) = shifted {
            all.push(format!(
                "Ctrl+Alt+Shift+{} {}",
                char::from(*digit),
                shifted.label()
            ));
        }
    }
    all.push(
        "Ctrl+Alt+minus field of view narrower, Ctrl+Alt+equals wider, Ctrl+Alt+Shift+minus or \
         equals the game's own (minus and equals: the two keys left of Backspace)"
            .to_owned(),
    );
    all.join(", ")
}

/// Looks at the keys until the process ends, asking for a cheat at each
/// chord pressed.
pub(super) fn start() {
    let spawned = std::thread::Builder::new()
        .name("victory-cheat-keys".into())
        .spawn(|| {
            let mut was = [false; DIGITS.len()];
            let mut fov_was = [false; 2];
            loop {
                std::thread::sleep(POLL);
                let chord = held(VK_CONTROL) && held(VK_MENU) && focused();
                for (i, digit) in DIGITS.iter().enumerate() {
                    let down = chord && held(u16::from(*digit));
                    if down && !was[i] {
                        let shift = held(VK_SHIFT);
                        let key = format!(
                            "Ctrl+Alt+{}{}",
                            if shift { "Shift+" } else { "" },
                            char::from(*digit)
                        );
                        let (plain, shifted) = KEYS[i];
                        let chosen = if shift { shifted } else { Some(plain) };
                        match chosen {
                            Some(cheat) => super::ask(cheat, &key),
                            None => tracing::info!(%key, "title cheats: no cheat on this key"),
                        }
                    }
                    was[i] = down;
                }
                for (i, place) in [PLACE_MINUS, PLACE_EQUALS].into_iter().enumerate() {
                    let down = chord && held_at(place);
                    if down && !fov_was[i] {
                        let shift = held(VK_SHIFT);
                        let step = match (shift, i) {
                            (true, _) => FovStep::Game,
                            (false, 0) => FovStep::Narrower,
                            (false, _) => FovStep::Wider,
                        };
                        let key = format!(
                            "Ctrl+Alt+{}{}",
                            if shift { "Shift+" } else { "" },
                            if i == 0 { "minus" } else { "equals" }
                        );
                        super::ask(Cheat::FieldOfView(step), &key);
                    }
                    fov_was[i] = down;
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "title cheats: the keys' thread did not start");
    }
}

/// The toggles `VICTORY_CHEATS_ON` turns on from the start (names separated
/// by commas: `invincible`, `vehicle-invincible`, `ammo`, `never-wanted`).
pub(super) fn at_start() -> Vec<Cheat> {
    parse(&std::env::var("VICTORY_CHEATS_ON").unwrap_or_default())
}

fn parse(list: &str) -> Vec<Cheat> {
    list.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .filter_map(|name| match name.to_ascii_lowercase().as_str() {
            "invincible" => Some(Cheat::Invincible(true)),
            "vehicle-invincible" => Some(Cheat::VehicleInvincible(true)),
            "ammo" => Some(Cheat::InfiniteAmmo(true)),
            "never-wanted" => Some(Cheat::NeverWanted(true)),
            _ => {
                tracing::warn!(
                    name,
                    "title cheats: VICTORY_CHEATS_ON names no toggle of that name"
                );
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_list_reads_the_toggles() {
        assert_eq!(
            parse(" Invincible,ammo,,never-wanted, spawn"),
            [
                Cheat::Invincible(true),
                Cheat::InfiniteAmmo(true),
                Cheat::NeverWanted(true)
            ]
        );
        assert!(parse("").is_empty());
    }

    #[test]
    fn every_digit_has_a_cheat_and_the_keys_are_said() {
        assert_eq!(DIGITS.len(), KEYS.len());
        let said = describe();
        assert!(said.starts_with("Ctrl+Alt+1 "), "{said}");
        assert!(said.contains("Ctrl+Alt+Shift+6 "), "{said}");
        assert!(said.contains("Ctrl+Alt+Shift+7 dynamic weather"), "{said}");
        assert!(said.contains("Ctrl+Alt+0 "), "{said}");
        assert!(said.contains("Ctrl+Alt+Shift+2 free camera"), "{said}");
        assert!(
            said.contains("Ctrl+Alt+Shift+5 teleport to the free camera"),
            "{said}"
        );
        assert!(said.contains("Ctrl+Alt+equals wider"), "{said}");
    }
}
