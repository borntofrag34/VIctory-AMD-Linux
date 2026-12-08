//! The title's task-queue function calls code of ours first, so that the
//! keyboard cheats (`victory_hle`'s `title_cheats`, `VICTORY_CHEATS=1`) have
//! a call-in on the threads that have the game's task queues. Installed only
//! when the cheats are asked for; otherwise the title is left as it is.
//!
//! Ported from ReTerryDavis/ReVIctory (`crates/victory-loader/src/queue_hook.rs`,
//! commit 8ba20c6, GPL-3.0-or-later), on our own site check and writer
//! ([`crate::resolution::write`]) and our code room ([`crate::console_insn::near`]).
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
//! `+0x2e5b80(phase, closure)` hands a closure to the calling thread's task
//! queue for `phase` (the queue table at +0x1400 of the thread's TLS block,
//! a phase's own queue or the one `+0xab56e40[phase]` names), or runs it at
//! once when the thread has none or is in that phase (bit 0 of
//! +0x1410+phase). About 2,300 places call it, from the game's update and
//! its workers: a thread that calls it is one with the queues, which is what
//! the game's cheats need (task queue 4).
//!
//! The patch: the function's first four instructions (`push r14 ; push rsi
//! ; push rdi ; push rbx`, five bytes) become a jump to code of ours that
//! calls the callback with the same arguments (`ecx`, `rdx`), then runs
//! those instructions and jumps back. Its first 14 bytes are compared first;
//! another build is left alone and said so.

use crate::frame_rate::Patched;
use crate::resolution::Site;

/// The function's offset in the image.
pub const QUEUE_AT: usize = 0x2e_5b80;
/// `push r14 ; push rsi ; push rdi ; push rbx`: the bytes replaced.
pub const PROLOGUE: [u8; 5] = [0x41, 0x56, 0x56, 0x57, 0x53];
/// Its first bytes as compared: the prologue, `sub rsp, 48h ; mov rdi, rdx
/// ; mov eax, [rip+...]`.
const HEAD: Site = Site {
    at: QUEUE_AT,
    what: "the title's task-queue function",
    bytes: &[
        0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x48, 0x48, 0x89, 0xd7, 0x8b, 0x05,
    ],
};

/// `rel32` from the end of an instruction at `end` to `to`.
fn rel(end: usize, to: usize) -> Option<[u8; 4]> {
    Some(i32::try_from(to as i64 - end as i64).ok()?.to_le_bytes())
}

/// The stub at `stub`: `push rcx ; push rdx ; sub rsp, 28h ; mov rax,
/// callback ; call rax ; add rsp, 28h ; pop rdx ; pop rcx`, the prologue,
/// `jmp` back behind it. (At the entry the stack is 8 off 16; two pushes
/// and 28h make the call's aligned. The function takes `ecx` and `rdx`.)
fn stub(stub: usize, function: usize, callback: usize) -> Option<Vec<u8>> {
    let mut code = vec![0x51, 0x52, 0x48, 0x83, 0xec, 0x28, 0x48, 0xb8];
    code.extend((callback as u64).to_le_bytes());
    code.extend([0xff, 0xd0, 0x48, 0x83, 0xc4, 0x28, 0x5a, 0x59]);
    code.extend(PROLOGUE);
    code.push(0xe9);
    let end = stub + code.len() + 4;
    code.extend(rel(end, function + PROLOGUE.len())?);
    Some(code)
}

/// Applies the patch to the image of `size` bytes at `base`: the task-queue
/// function calls `callback(phase, closure)` first.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet; `callback` is an
/// `extern "system" fn(i32, usize)` that lives as long as the image and
/// does not unwind.
pub unsafe fn apply(base: usize, size: usize, callback: usize) -> Patched {
    // SAFETY: as the caller says.
    match unsafe { crate::resolution::matches(base, size, &HEAD) } {
        Patched::Done => {}
        other => return other,
    }
    let function = base + QUEUE_AT;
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
    let site = format!("{QUEUE_AT:#x}");
    match done {
        Patched::Done => {
            tracing::info!(%site, "title queue: the task-queue function calls ours first (VICTORY_CHEATS)");
            Ok(())
        }
        Patched::Differs => {
            tracing::warn!(%site, "title queue: not patched, the bytes there are not the ones expected (another build?)");
            Err("the game's task-queue code is not the one expected (another build?)")
        }
        Patched::Failed(why) => {
            tracing::warn!(%site, why, "title queue: not patched");
            Err(why)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stub_calls_then_goes_on() {
        let code = stub(0x1000, 0x5000, 0x1122_3344_5566_7788).unwrap();
        assert_eq!(
            &code[..8],
            &[0x51, 0x52, 0x48, 0x83, 0xec, 0x28, 0x48, 0xb8]
        );
        assert_eq!(
            u64::from_le_bytes(code[8..16].try_into().unwrap()),
            0x1122_3344_5566_7788
        );
        assert_eq!(&code[24..29], &PROLOGUE);
        let end = 0x1000 + code.len();
        let back = i64::from(i32::from_le_bytes(code[30..34].try_into().unwrap()));
        assert_eq!(end as i64 + back, 0x5005);
        assert!(HEAD.bytes.starts_with(&PROLOGUE));
    }
}
