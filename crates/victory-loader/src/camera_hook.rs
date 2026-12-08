//! The title's camera-frame function calls code of ours first, so that the
//! keyboard cheats' free camera and field-of-view override (`victory_hle`'s
//! `title_cheats`, `VICTORY_CHEATS=1`) can change the frame the game is about
//! to show. Installed only when the cheats are asked for; otherwise the title
//! is left as it is.
//!
//! Ported from ReTerryDavis/ReVIctory (`crates/victory-loader/src/camera_hook.rs`,
//! commit 36463ab, GPL-3.0-or-later), on our own site check and writer
//! ([`crate::resolution::write`]) and our code room ([`crate::console_insn::near`]).
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
//! once a frame `+0xa81940` copies the active camera (`+0xa02cf40`: the
//! right, forward and up rows, the position with its 32 m sector packed in
//! the fourth float, the vertical field of view at `+0x50`) into a frame on
//! its stack and calls `+0x4a247e0(frame, camera manager, viewport)`, which
//! builds the render viewport from that frame (`+0x874e80`). The function
//! takes `rcx`, `rdx` and `r8` and reads no other argument register.
//!
//! The patch: the function's first four instructions (`push r14 ; push rsi
//! ; push rdi ; push rbx`, five bytes) become a jump to code of ours that
//! calls the callback with the same three arguments, then runs those
//! instructions and jumps back. Its first 16 bytes are compared first;
//! another build is left alone and said so.

use crate::frame_rate::Patched;
use crate::resolution::Site;

/// The function's offset in the image.
pub const CAMERA_AT: usize = 0x4a2_47e0;
/// `push r14 ; push rsi ; push rdi ; push rbx`: the bytes replaced.
pub const PROLOGUE: [u8; 5] = [0x41, 0x56, 0x56, 0x57, 0x53];
/// Its first bytes as compared: the prologue, `sub rsp, 48h ; vmovaps
/// [rsp+30h], xmm6`, the start of `mov rsi, r8`.
const HEAD: Site = Site {
    at: CAMERA_AT,
    what: "the title's camera-frame function",
    bytes: &[
        0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x48, 0xc5, 0xf8, 0x29, 0x74, 0x24, 0x30,
        0x4c,
    ],
};

/// `rel32` from the end of an instruction at `end` to `to`.
fn rel(end: usize, to: usize) -> Option<[u8; 4]> {
    Some(i32::try_from(to as i64 - end as i64).ok()?.to_le_bytes())
}

/// The stub at `stub`: `push rcx ; push rdx ; push r8 ; sub rsp, 20h ; mov
/// rax, callback ; call rax ; add rsp, 20h ; pop r8 ; pop rdx ; pop rcx`,
/// the prologue, `jmp` back behind it. (At the entry the stack is 8 off 16;
/// three pushes make it aligned and 20h keeps it so for the call.)
fn stub(stub: usize, function: usize, callback: usize) -> Option<Vec<u8>> {
    let mut code = vec![0x51, 0x52, 0x41, 0x50, 0x48, 0x83, 0xec, 0x20, 0x48, 0xb8];
    code.extend((callback as u64).to_le_bytes());
    code.extend([0xff, 0xd0, 0x48, 0x83, 0xc4, 0x20, 0x41, 0x58, 0x5a, 0x59]);
    code.extend(PROLOGUE);
    code.push(0xe9);
    let end = stub + code.len() + 4;
    code.extend(rel(end, function + PROLOGUE.len())?);
    Some(code)
}

/// Applies the patch to the image of `size` bytes at `base`: the
/// camera-frame function calls `callback(frame, camera manager, viewport)`
/// first.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet; `callback` is an
/// `extern "system" fn(*mut u8, usize, usize)` that lives as long as the
/// image and does not unwind.
pub unsafe fn apply(base: usize, size: usize, callback: usize) -> Patched {
    // SAFETY: as the caller says.
    match unsafe { crate::resolution::matches(base, size, &HEAD) } {
        Patched::Done => {}
        other => return other,
    }
    let function = base + CAMERA_AT;
    let Some(stub_at) = crate::console_insn::near(function) else {
        return Patched::Failed("no room for code near the title's");
    };
    let (Some(code), Some(jump)) = (
        stub(stub_at, function, callback),
        crate::console_insn::jump(function, stub_at),
    ) else {
        return Patched::Failed("out of reach");
    };
    // SAFETY: our own fresh code memory, which nothing runs yet.
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), stub_at as *mut u8, code.len()) };
    // SAFETY: as the caller says; the jump replaces the four whole
    // instructions of the prologue (compared with the rest of the head).
    unsafe { crate::resolution::write(base, size, &HEAD, &jump) }
}

/// Applies the patch, saying what was done: whether the function calls
/// ours now, or why not.
///
/// # Safety
/// As [`apply`].
pub unsafe fn install(base: usize, size: usize, callback: usize) -> Result<(), &'static str> {
    // SAFETY: as the caller says.
    let done = unsafe { apply(base, size, callback) };
    let site = format!("{CAMERA_AT:#x}");
    match done {
        Patched::Done => {
            tracing::info!(%site, "title camera: the camera-frame function calls ours first (VICTORY_CHEATS)");
            Ok(())
        }
        Patched::Differs => {
            tracing::warn!(%site, "title camera: not patched, the bytes there are not the ones expected (another build?)");
            Err("the game's camera-frame code is not the one expected (another build?)")
        }
        Patched::Failed(why) => {
            tracing::warn!(%site, why, "title camera: not patched");
            Err(why)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stub_keeps_three_arguments_then_goes_on() {
        let code = stub(0x1000, 0x5000, 0x1122_3344_5566_7788).unwrap();
        assert_eq!(
            &code[..10],
            &[0x51, 0x52, 0x41, 0x50, 0x48, 0x83, 0xec, 0x20, 0x48, 0xb8]
        );
        assert_eq!(
            u64::from_le_bytes(code[10..18].try_into().unwrap()),
            0x1122_3344_5566_7788
        );
        assert_eq!(
            &code[18..28],
            &[0xff, 0xd0, 0x48, 0x83, 0xc4, 0x20, 0x41, 0x58, 0x5a, 0x59]
        );
        assert_eq!(&code[28..33], &PROLOGUE);
        let end = 0x1000 + code.len();
        let back = i64::from(i32::from_le_bytes(code[34..38].try_into().unwrap()));
        assert_eq!(end as i64 + back, 0x5005);
        assert!(HEAD.bytes.starts_with(&PROLOGUE));
    }
}
