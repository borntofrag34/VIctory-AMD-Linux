//! The title's limit on the camera's turn between two frames, taken out
//! (`VICTORY_TURN_LIMIT`: unset, the limit is taken out; `=1` leaves the
//! title's code as it is). Issue #121, point 5.
//!
//! At +0x8752d4 (`game_scarlett_master.exe` 1.0.2.1, build
//! `b99f876b74d4a77f`) a `ja +326h` jumps to code that turns the last
//! frame's camera towards the current one when the turn between them is
//! above about 330 degrees a second times the frame's time. The motion
//! vectors are made from that last camera, so a fast turn's are far too
//! short (at 30 degrees a frame, 105 pixels reported where the picture moved
//! 530), and the upscaler draws what the camera follows twice or breaks it
//! up. With the mouse camera (`VICTORY_MOUSE_CAMERA=direct`) a turn above
//! 330 degrees a second is common. The jump becomes six `nop`s, the path of
//! a slow turn, with nothing else of the function moved.
//!
//! The six bytes are compared before they are written, on the retail build
//! only; another build, or other bytes there, are left alone and said so.
//!
//! Ported from tyr0nsur/Darner 8d7b3f74 (trustno1-coder,
//! `DARNER_TURN_LIMIT`); the same idea as larp PR #3362.

// Off Windows only the tests use the pure parts.
#![cfg_attr(not(windows), allow(dead_code))]

use crate::frame_rate::Patched;

/// The retail title build this offset belongs to (`fsr_4k::RETAIL_BUILD`).
#[cfg(test)]
const RETAIL_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The switch: `1` keeps the title's limit; unset or anything else takes it
/// out.
const SWITCH: &str = "VICTORY_TURN_LIMIT";

/// +0x8752d4: `ja +326h` (`jbe`'s opposite: the turn is above the limit).
const SITE: usize = 0x0087_52d4;
/// The stock bytes at [`SITE`]: `ja rel32 +0x326`.
const STOCK: [u8; 6] = [0x0F, 0x87, 0x26, 0x03, 0x00, 0x00];
/// What goes there: six `nop`s, the way of a slow turn.
const NOPS: [u8; 6] = [0x90; 6];

/// What the run asks of the patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked {
    /// Take the limit out of the retail build.
    Patch,
    /// `VICTORY_TURN_LIMIT=1`: the title's limit stays.
    Kept,
    /// Another build of the title: left untouched.
    OtherBuild,
}

/// What this run does, from the build and the switch's value. Pure, so a
/// test can say both.
pub(crate) fn asked(retail: bool, switch: Option<&std::ffi::OsStr>) -> Asked {
    if switch.is_some_and(|value| value == "1") {
        Asked::Kept
    } else if retail {
        Asked::Patch
    } else {
        Asked::OtherBuild
    }
}

/// Writes the `nop`s over `code` (the six bytes at [`SITE`]) if they are the
/// stock jump; anything else is left as it is.
pub(crate) fn patch(code: &mut [u8]) -> Patched {
    if code != STOCK {
        return Patched::Differs;
    }
    code.copy_from_slice(&NOPS);
    Patched::Done
}

/// Takes the limit out of the image of `size` bytes at `base`, if [`SITE`]
/// holds the stock jump.
///
/// # Safety
/// `base..base + size` is the mapped retail image, and nothing of its code
/// runs yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize) -> Patched {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    if SITE.checked_add(STOCK.len()).is_none_or(|end| end > size) {
        return Patched::Failed("outside the image");
    }
    let at = base + SITE;
    // SAFETY: inside the mapped image (checked above).
    let there = unsafe { std::slice::from_raw_parts(at as *const u8, STOCK.len()) };
    if there != STOCK {
        return Patched::Differs;
    }
    let mut old = 0;
    // SAFETY: the jump's six bytes, made writable for this and put back;
    // nothing runs them yet.
    unsafe {
        if VirtualProtect(
            at as *const _,
            STOCK.len(),
            PAGE_EXECUTE_READWRITE,
            &mut old,
        ) == 0
        {
            return Patched::Failed("Windows would not make it writable");
        }
        let done = patch(std::slice::from_raw_parts_mut(at as *mut u8, STOCK.len()));
        VirtualProtect(at as *const _, STOCK.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, STOCK.len());
        done
    }
}

/// Takes the limit out unless `VICTORY_TURN_LIMIT=1`, on the retail build
/// only (`retail`, said by the caller from the build's hash). Says what
/// became of it in the log.
///
/// # Safety
/// `base..base + size` is the mapped title image, and nothing of the title
/// runs yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize, retail: bool) -> Option<Patched> {
    const WITHOUT: &str = "the motion vectors of fast turns stay short";
    match asked(retail, std::env::var_os(SWITCH).as_deref()) {
        Asked::Kept => {
            tracing::info!(
                "turn limit: the title's limit on the camera's turn between frames is left (VICTORY_TURN_LIMIT=1)"
            );
            None
        }
        Asked::OtherBuild => {
            tracing::warn!(
                "turn limit: not patched, this title build is not the one the offset belongs to; {WITHOUT}"
            );
            None
        }
        Asked::Patch => {
            // SAFETY: forwarded from this function's contract.
            let done = unsafe { apply(base, size) };
            match done {
                Patched::Done => tracing::info!(
                    site = %format_args!("{SITE:#x}"),
                    "turn limit: taken out, the motion vectors follow the camera through fast turns (VICTORY_TURN_LIMIT=1 keeps it)"
                ),
                Patched::Differs => tracing::warn!(
                    site = %format_args!("{SITE:#x}"),
                    "turn limit: not patched, the title's bytes there are not the ones expected (another build?); {WITHOUT}"
                ),
                Patched::Failed(why) => tracing::warn!(why, "turn limit: not patched; {WITHOUT}"),
            }
            Some(done)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn the_limit_is_taken_out_unless_the_switch_is_one() {
        assert_eq!(asked(true, None), Asked::Patch);
        assert_eq!(asked(true, Some(OsStr::new("0"))), Asked::Patch);
        assert_eq!(asked(true, Some(OsStr::new("1"))), Asked::Kept);
        assert_eq!(asked(false, None), Asked::OtherBuild);
        assert_eq!(asked(false, Some(OsStr::new("1"))), Asked::Kept);
    }

    /// The stock bytes become six `nop`s of the same length; other bytes are
    /// refused and left alone, and a second pass finds ours and refuses too.
    #[test]
    fn the_stock_jump_becomes_nops_and_other_bytes_are_refused() {
        assert_eq!(STOCK[..2], [0x0F, 0x87], "a ja rel32");
        assert_eq!(STOCK.len(), NOPS.len());
        let mut code = STOCK;
        assert_eq!(patch(&mut code), Patched::Done);
        assert_eq!(code, NOPS);
        assert_eq!(patch(&mut code), Patched::Differs);
        assert_eq!(code, NOPS);
        let mut other = [0x0F, 0x87, 0x27, 0x03, 0x00, 0x00];
        assert_eq!(patch(&mut other), Patched::Differs);
        assert_eq!(other, [0x0F, 0x87, 0x27, 0x03, 0x00, 0x00]);
        let mut short = [0x0F, 0x87, 0x26, 0x03];
        assert_eq!(patch(&mut short), Patched::Differs);
    }

    /// The same over an image: the site in a buffer, written only there and
    /// only when its bytes are the stock ones.
    #[cfg(windows)]
    #[test]
    fn applies_over_the_stock_bytes_only() {
        let mut image = vec![0xCCu8; SITE + 16];
        image[SITE..SITE + 6].copy_from_slice(&STOCK);
        let base = image.as_mut_ptr() as usize;
        assert_eq!(
            unsafe { apply(base, SITE + 5) },
            Patched::Failed("outside the image")
        );
        image[SITE + 2] = 0x27;
        assert_eq!(unsafe { apply(base, image.len()) }, Patched::Differs);
        assert_eq!(image[SITE..SITE + 6], [0x0F, 0x87, 0x27, 0x03, 0x00, 0x00]);
        image[SITE + 2] = 0x26;
        assert_eq!(unsafe { apply(base, image.len()) }, Patched::Done);
        assert_eq!(image[SITE..SITE + 6], NOPS);
        assert!(
            image[..SITE]
                .iter()
                .chain(&image[SITE + 6..])
                .all(|&b| b == 0xCC)
        );
        assert_eq!(unsafe { apply(base, image.len()) }, Patched::Differs);
    }

    /// With the retail image named by `VICTORY_TURN_LIMIT_TEST_IMAGE`, the
    /// build is the one the offset belongs to and the stock jump is there.
    #[test]
    fn the_retail_image_has_the_stock_jump() {
        let Some(file) = std::env::var_os("VICTORY_TURN_LIMIT_TEST_IMAGE") else {
            return;
        };
        let bytes = std::fs::read(file).expect("reading VICTORY_TURN_LIMIT_TEST_IMAGE");
        let image = crate::prepare(&bytes).expect("parsing the title image");
        assert_eq!(
            image.original_hash.to_hex().as_str(),
            RETAIL_BUILD,
            "VICTORY_TURN_LIMIT_TEST_IMAGE is another build of the title"
        );
        let at = image
            .info
            .rva_to_file_offset(u32::try_from(SITE).expect("the offset fits"))
            .expect("the site is file-backed") as usize;
        assert_eq!(bytes[at..at + STOCK.len()], STOCK);
    }
}
