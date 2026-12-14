//! Ported from ReTerryDavis/ReVIctory `callhook.rs` (d8d805e,
//! GPL-3.0-or-later), itself from gamingwithhomie/larp `callhook.rs`, itself
//! from tyr0nsur/Darner (TrustNo1). Changed here: thunks and stubs share one
//! block from [`crate::console_insn::near`] (the allocator our other stubs
//! use), not a page of their own each.
//!
//! Small hooks in the title's code: a function entry turned into a jump to a
//! thunk of ours (entry hook), whose routine may take the function's return
//! address so more code of ours runs after it returns (an after stub).
//!
//! Why not a detour handing the original back as a callable trampoline:
//! running code *after* the title function returns would then mean calling
//! it from the hook with the function's exact (and, here, unknown) argument
//! and return ABI. This hook instead keeps the title's own prologue in the
//! thunk: the title sees the same registers, flags and stack as without it,
//! and the routine only has to swap the return address on the stack.
//!
//! The thunk saves every volatile general register, the flags and xmm0-5,
//! calls a routine of ours with a pointer to the saved general registers
//! ([`Regs`]), restores everything, runs the bytes it replaced (the entry
//! hook's prologue) and jumps on to the original code: the title sees the
//! same registers, flags and stack as without it. The routine runs on a
//! 16-byte aligned stack with its shadow space.
//!
//! A routine may replace [`Regs::ret`] (the return address of the function
//! being entered) with an [`after_stub`]: the function then returns there,
//! the stub calls a second routine with the function's `rax` and a slot to
//! put the real return address in, and returns there with `rax` and xmm0 as
//! the function left them.
//!
//! A call can be redirected too ([`redirect_call`], from gamingwithhomie/larp
//! `callhook.rs` at 37fa8a2b): the five bytes of one `call target` become a
//! call to a thunk that runs a routine and jumps on to `target`, so only that
//! call site is hooked, not every caller of `target`.
//!
//! The title's bytes are checked before anything is written; a different
//! build is refused and left untouched.

use anyhow::{Result, bail};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The general registers as the thunk saved them, lowest address first;
/// `ret` is the return address on the stack (writable: see the module).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Regs {
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rax: u64,
    pub flags: u64,
    pub ret: u64,
}

/// Called before the hooked code, with the saved registers.
pub type Before = unsafe extern "C" fn(*mut Regs);
/// Called when a function whose return an [`after_stub`] took returns:
/// its `rax`, and the slot to write the real return address into.
pub type After = unsafe extern "C" fn(u64, *mut u64);

/// The thunk: saves, calls `before`, restores, runs `replaced`, jumps to
/// `resume`. Position independent.
fn before_thunk(before: usize, replaced: &[u8], resume: usize) -> Vec<u8> {
    let mut c = vec![
        0x9C, 0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53,
    ];
    c.extend([0x48, 0x81, 0xEC, 0x88, 0, 0, 0]); // sub rsp, 0x88
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x7F, 0x44 | (x << 3), 0x24, 0x20 + 0x10 * x]); // movdqu [rsp+..], xmmN
    }
    c.extend([0x48, 0x8D, 0x8C, 0x24, 0x88, 0, 0, 0]); // lea rcx, [rsp+0x88]: the saved registers
    c.extend([0x48, 0xB8]);
    c.extend((before as u64).to_le_bytes()); // mov rax, before
    c.extend([0xFF, 0xD0]); // call rax
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x6F, 0x44 | (x << 3), 0x24, 0x20 + 0x10 * x]); // movdqu xmmN, [rsp+..]
    }
    c.extend([0x48, 0x81, 0xC4, 0x88, 0, 0, 0]); // add rsp, 0x88
    c.extend([
        0x41, 0x5B, 0x41, 0x5A, 0x41, 0x59, 0x41, 0x58, 0x5A, 0x59, 0x58, 0x9D,
    ]);
    c.extend(replaced);
    c.extend([0xFF, 0x25, 0, 0, 0, 0]); // jmp [rip]
    c.extend((resume as u64).to_le_bytes());
    c
}

/// The thunk of [`hook_inside`]: as [`before_thunk`], but the stack is
/// aligned for the routine whatever it is at the hooked place (rbx keeps
/// the stack pointer to go back to). Position independent.
fn inside_thunk(before: usize, replaced: &[u8], resume: usize) -> Vec<u8> {
    let mut c = vec![
        0x9C, 0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53,
    ];
    c.push(0x53); // push rbx
    c.extend([0x48, 0x89, 0xE3]); // mov rbx, rsp
    c.extend([0x48, 0x83, 0xE4, 0xF0]); // and rsp, -16
    c.extend([0x48, 0x81, 0xEC, 0x80, 0, 0, 0]); // sub rsp, 0x80: shadow space, xmm0-5
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x7F, 0x44 | (x << 3), 0x24, 0x20 + 0x10 * x]); // movdqu [rsp+..], xmmN
    }
    c.extend([0x48, 0x8D, 0x4B, 0x08]); // lea rcx, [rbx+8]: the saved registers
    c.extend([0x48, 0xB8]);
    c.extend((before as u64).to_le_bytes()); // mov rax, before
    c.extend([0xFF, 0xD0]); // call rax
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x6F, 0x44 | (x << 3), 0x24, 0x20 + 0x10 * x]); // movdqu xmmN, [rsp+..]
    }
    c.extend([0x48, 0x89, 0xDC]); // mov rsp, rbx
    c.push(0x5B); // pop rbx
    c.extend([
        0x41, 0x5B, 0x41, 0x5A, 0x41, 0x59, 0x41, 0x58, 0x5A, 0x59, 0x58, 0x9D,
    ]);
    c.extend(replaced);
    c.extend([0xFF, 0x25, 0, 0, 0, 0]); // jmp [rip]
    c.extend((resume as u64).to_le_bytes());
    c
}

/// The stub a function returns to when a [`Before`] routine took its
/// return ([`after_stub`]).
fn after_code(after: usize) -> Vec<u8> {
    let mut c = vec![0x48, 0x83, 0xEC, 0x08, 0x50, 0x48, 0x83, 0xEC, 0x30]; // sub rsp,8; push rax; sub rsp,0x30
    c.extend([0xF3, 0x0F, 0x7F, 0x44, 0x24, 0x20]); // movdqu [rsp+0x20], xmm0
    c.extend([0x48, 0x89, 0xC1, 0x48, 0x8D, 0x54, 0x24, 0x38]); // mov rcx, rax; lea rdx, [rsp+0x38]
    c.extend([0x48, 0xB8]);
    c.extend((after as u64).to_le_bytes());
    c.extend([0xFF, 0xD0]); // call rax
    c.extend([0xF3, 0x0F, 0x6F, 0x44, 0x24, 0x20]); // movdqu xmm0, [rsp+0x20]
    c.extend([0x48, 0x83, 0xC4, 0x30, 0x58, 0xC3]); // add rsp,0x30; pop rax; ret
    c
}

/// Room for thunks and stubs: where it is and the bytes used, one block
/// within `rel32` reach of the first hook's entry (all the title's code is
/// within reach of it, as the image is smaller than 2 GB).
static ROOM: std::sync::Mutex<Option<(usize, usize)>> = std::sync::Mutex::new(None);

/// Our code in [`ROOM`], which is readable, writable and executable as
/// [`crate::console_insn::near`] made it; `near_to` places the room when it
/// is made.
fn place(near_to: usize, code: &[u8]) -> Result<usize> {
    let mut room = ROOM.lock().unwrap_or_else(|e| e.into_inner());
    if room.is_none() {
        *room = crate::console_insn::near(near_to).map(|at| (at, 0));
    }
    let Some((at, used)) = room.as_mut() else {
        bail!("no memory for a hook thunk near {near_to:#x}");
    };
    if *used + code.len() > crate::console_insn::STUBS_LEN {
        bail!("hook thunks: no room left");
    }
    let stub = *at + *used;
    // SAFETY: inside the room, which nothing runs at `stub` yet.
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, code.len()) };
    *used += code.len().next_multiple_of(16);
    // SAFETY: our own memory, just written.
    unsafe { FlushInstructionCache(GetCurrentProcess(), stub as _, code.len()) };
    Ok(stub)
}

/// Writes `bytes` over the code at `at`.
///
/// # Safety
/// `at..at + bytes.len()` is mapped code no thread is running.
unsafe fn write_code(at: usize, bytes: &[u8]) -> Result<()> {
    let mut old = 0;
    // SAFETY: the caller's range.
    if unsafe { VirtualProtect(at as _, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
        bail!(
            "VirtualProtect(code) failed: {}",
            std::io::Error::last_os_error()
        );
    }
    // SAFETY: writable now; see the caller's promise.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
        VirtualProtect(at as _, bytes.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as _, bytes.len());
    }
    Ok(())
}

fn rel32(from_end: usize, to: usize) -> Result<[u8; 4]> {
    let rel = to as i64 - from_end as i64;
    match i32::try_from(rel) {
        Ok(r) => Ok(r.to_le_bytes()),
        Err(_) => bail!("hook thunk out of rel32 reach"),
    }
}

/// Turns the function entry at `entry`, whose first bytes must be
/// `prologue` (whole instructions, position independent, at least 5
/// bytes), into a jump to a thunk that runs `before`, then the prologue,
/// then the function from `entry + prologue.len()`. Refuses (and changes
/// nothing) if the bytes differ.
///
/// # Safety
/// `entry` is mapped title code that no thread runs yet, and no code jumps
/// into the middle of the prologue.
pub unsafe fn hook_entry(entry: usize, prologue: &[u8], before: Before) -> Result<()> {
    // SAFETY: the caller's promise; a position-independent prologue stands
    // for itself in the thunk.
    unsafe { hook_entry_as(entry, prologue, prologue, before) }
}

/// [`hook_entry`] for a prologue that is not position independent: the
/// thunk runs `instead` in its place, which must do the same from anywhere
/// (a `mov rax, [rip+x]` given as `mov rax, [its absolute address]`) and
/// leave the flags and every other register as the prologue does.
///
/// # Safety
/// As [`hook_entry`]; `instead` is code that does what `prologue` does at
/// `entry`.
pub unsafe fn hook_entry_as(entry: usize, prologue: &[u8], instead: &[u8], before: Before) -> Result<()> {
    if prologue.len() < 5 {
        bail!(
            "a prologue of {} bytes has no room for a jump",
            prologue.len()
        );
    }
    // SAFETY: the caller's mapped code.
    let found = unsafe { std::slice::from_raw_parts(entry as *const u8, prologue.len()) };
    if found != prologue {
        bail!("bytes at {entry:#x} are {found:02x?}, expected {prologue:02x?}");
    }
    let thunk = place(
        entry,
        &before_thunk(before as usize, instead, entry + prologue.len()),
    )?;
    let mut jump = vec![0xE9];
    jump.extend(rel32(entry + 5, thunk)?);
    jump.resize(prologue.len(), 0x90);
    // SAFETY: the caller's promise.
    unsafe { write_code(entry, &jump) }
}

/// Hooks the instructions at `at`, inside a function, which must be
/// `replaced` (whole instructions, position independent, at least 5
/// bytes): they become a jump to a thunk that runs `before`, then
/// `replaced`, then goes on at `at + replaced.len()`. Refuses (and changes
/// nothing) if the bytes differ.
///
/// Unlike [`hook_entry`], whose thunk relies on the stack being as at a
/// function's entry (16-byte aligned plus the return address), the thunk
/// aligns the stack itself, so `before` runs on an aligned stack whatever
/// the function's frame is there. [`Regs::ret`] is then the quadword on top
/// of the title's stack at `at`, not a return address: leave it.
///
/// # Safety
/// `at` is mapped title code that no thread runs yet, and no code jumps
/// into the middle of `replaced`.
pub unsafe fn hook_inside(at: usize, replaced: &[u8], before: Before) -> Result<()> {
    if replaced.len() < 5 {
        bail!("{} bytes have no room for a jump", replaced.len());
    }
    // SAFETY: the caller's mapped code.
    let found = unsafe { std::slice::from_raw_parts(at as *const u8, replaced.len()) };
    if found != replaced {
        bail!("bytes at {at:#x} are {found:02x?}, expected {replaced:02x?}");
    }
    let thunk = place(
        at,
        &inside_thunk(before as usize, replaced, at + replaced.len()),
    )?;
    let mut jump = vec![0xE9];
    jump.extend(rel32(at + 5, thunk)?);
    jump.resize(replaced.len(), 0x90);
    // SAFETY: the caller's promise.
    unsafe { write_code(at, &jump) }
}

/// `jmp [rip+0]` followed by the absolute address `to`: a jump from
/// anywhere, 14 bytes.
fn absolute_jump(to: usize) -> Vec<u8> {
    let mut c = vec![0xFF, 0x25, 0, 0, 0, 0];
    c.extend((to as u64).to_le_bytes());
    c
}

/// Replaces the function at `entry` whole (after gamingwithhomie/larp's
/// `larp_loader::replace`, which this does with a trampoline back kept):
/// its first bytes, which must be `prologue` (whole instructions, position
/// independent, at least 5 bytes), become a jump to `to`, a function of
/// ours with the same calling convention, which returns to the title's
/// caller. Returns the address of the function as it was (the prologue,
/// then a jump to `entry + prologue.len()`), callable with the same
/// convention. Refuses (and changes nothing) if the bytes differ.
///
/// # Safety
/// `entry` is mapped title code that no thread runs yet, no code jumps into
/// the middle of the prologue, and `to` does what the title's callers of
/// `entry` may rely on.
pub unsafe fn replace(entry: usize, prologue: &[u8], to: usize) -> Result<usize> {
    if prologue.len() < 5 {
        bail!("a prologue of {} bytes has no room for a jump", prologue.len());
    }
    // SAFETY: the caller's mapped code.
    let found = unsafe { std::slice::from_raw_parts(entry as *const u8, prologue.len()) };
    if found != prologue {
        bail!("bytes at {entry:#x} are {found:02x?}, expected {prologue:02x?}");
    }
    let mut original = prologue.to_vec();
    original.extend(absolute_jump(entry + prologue.len()));
    let original = place(entry, &original)?;
    let stub = place(entry, &absolute_jump(to))?;
    let mut jump = vec![0xE9];
    jump.extend(rel32(entry + 5, stub)?);
    jump.resize(prologue.len(), 0x90);
    // SAFETY: the caller's promise.
    unsafe { write_code(entry, &jump)? };
    Ok(original)
}

/// Whether `found` are the five bytes of `call target` at `site`.
pub fn is_call_to(found: &[u8], site: usize, target: usize) -> bool {
    match rel32(site + 5, target) {
        Ok(rel) => found.len() == 5 && found[0] == 0xE8 && found[1..] == rel,
        Err(_) => false,
    }
}

/// Turns the `call target` at `site` into a call of `to`, a function of
/// ours with the same calling convention, through a jump placed within
/// reach. Refuses (and changes nothing) if the bytes are not that call.
///
/// # Safety
/// `site` is mapped title code that no thread runs yet, and `to` does what
/// the caller at `site` relies on `target` for.
pub unsafe fn retarget_call(site: usize, target: usize, to: usize) -> Result<()> {
    // SAFETY: the caller's mapped code.
    let found = unsafe { std::slice::from_raw_parts(site as *const u8, 5) };
    if !is_call_to(found, site, target) {
        bail!("bytes at {site:#x} are {found:02x?}, not a call to {target:#x}");
    }
    let stub = place(site, &absolute_jump(to))?;
    let mut call = vec![0xE8];
    call.extend(rel32(site + 5, stub)?);
    // SAFETY: the caller's promise.
    unsafe { write_code(site, &call) }
}

/// Redirects the `call target` at `site` to a thunk that runs `before`,
/// then jumps to `target`: `target` sees the registers, flags and stack of
/// the original call, and [`Regs::ret`] is the call's return (`site + 5`),
/// which `before` may replace with an [`after_stub`]. Refuses (and changes
/// nothing) unless the five bytes there are that call.
///
/// # Safety
/// `site` is mapped title code that no thread runs yet.
pub unsafe fn redirect_call(site: usize, target: usize, before: Before) -> Result<()> {
    // SAFETY: the caller's mapped code.
    let found = unsafe { std::slice::from_raw_parts(site as *const u8, 5) };
    if !is_call_to(found, site, target) {
        bail!("bytes at {site:#x} are {found:02x?}, not a call to {target:#x}");
    }
    let thunk = place(site, &before_thunk(before as usize, &[], target))?;
    let mut call = vec![0xE8];
    call.extend(rel32(site + 5, thunk)?);
    // SAFETY: the caller's promise.
    unsafe { write_code(site, &call) }
}

/// Makes the `call target` at `site` give `value` in `rax` without calling
/// `target`: the call goes to a stub of ours that loads `value` and
/// returns, leaving every other register and the flags as they were (so it
/// stands for a getter such as `mov rax, [rip+x]; ret` whatever its
/// callers assume of it). With `before`, the stub first runs that routine
/// as [`redirect_call`]'s thunk does (every volatile register saved). For
/// this call site only. Refuses (and changes nothing) unless the five
/// bytes there are that call. (After tyr0nsur/Darner 39f14dad's
/// `call_site`, which calls a Rust function in the getter's place.)
///
/// # Safety
/// `site` is mapped title code that no thread runs yet.
pub unsafe fn call_returning(site: usize, target: usize, value: u64, before: Option<Before>) -> Result<()> {
    // SAFETY: the caller's mapped code.
    let found = unsafe { std::slice::from_raw_parts(site as *const u8, 5) };
    if !is_call_to(found, site, target) {
        bail!("bytes at {site:#x} are {found:02x?}, not a call to {target:#x}");
    }
    let mut load = vec![0x48, 0xB8];
    load.extend(value.to_le_bytes()); // mov rax, value
    let stub = match before {
        None => {
            load.push(0xC3); // ret
            place(site, &load)?
        }
        Some(before) => {
            let ret = place(site, &[0xC3])?;
            place(site, &before_thunk(before as usize, &load, ret))?
        }
    };
    let mut call = vec![0xE8];
    call.extend(rel32(site + 5, stub)?);
    // SAFETY: the caller's promise.
    unsafe { write_code(site, &call) }
}

/// Puts `stub` (position-independent code of ours that ends in `ret` and
/// leaves every register the title's code at `site` still needs) within
/// reach of `site` and writes a call to it over the instructions `old` there
/// (whole instructions, five bytes or more; the rest of them become `nop`s).
/// The stub does what `old` did, or what stands for it. Refuses (and changes
/// nothing) if the bytes at `site` are not `old`. (After gamingwithhomie/larp
/// `larp_loader::call_stub`, by way of Edynu/larp-amd-rdna 03205382c.)
///
/// # Safety
/// `site` is mapped title code that no thread runs yet, whose bytes `old`
/// are whole instructions that no branch enters but at their first; `stub`
/// may run in their place.
pub unsafe fn call_stub(site: usize, old: &[u8], stub: &[u8]) -> Result<()> {
    if old.len() < 5 {
        bail!("{} bytes have no room for a call", old.len());
    }
    if stub.is_empty() {
        bail!("an empty stub");
    }
    // SAFETY: the caller's mapped code.
    let found = unsafe { std::slice::from_raw_parts(site as *const u8, old.len()) };
    if found != old {
        bail!("bytes at {site:#x} are {found:02x?}, expected {old:02x?}");
    }
    let at = place(site, stub)?;
    let mut new = vec![0x90; old.len()];
    new[0] = 0xE8;
    new[1..5].copy_from_slice(&rel32(site + 5, at)?);
    // SAFETY: the caller's promise.
    unsafe { write_code(site, &new) }
}

/// The address of a stub that calls `after` (see the module); one per
/// routine, made once. `near_to` is the entry it will serve: the room for
/// thunks and stubs goes near it when this is the first code placed, so the
/// entry's thunk is within `rel32` reach of the entry too.
pub fn after_stub(after: After, near_to: usize) -> Result<usize> {
    static MADE: std::sync::Mutex<Vec<(usize, usize)>> = std::sync::Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(_, stub)) = made.iter().find(|m| m.0 == after as usize) {
        return Ok(stub);
    }
    // The stub itself is reached by a return, not a rel32.
    let stub = place(near_to, &after_code(after as usize))?;
    made.push((after as usize, stub));
    Ok(stub)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static ENTRY_SEEN: Mutex<Vec<Regs>> = Mutex::new(Vec::new());
    static RETURNED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
    static STUB: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn take_return(regs: *mut Regs) {
        // SAFETY: the thunk's saved registers.
        let r = unsafe { &mut *regs };
        ENTRY_SEEN.lock().unwrap().push(*r);
        RETURNS.with(|s| s.borrow_mut().push(r.ret));
        r.ret = STUB.load(Ordering::Relaxed) as u64;
    }

    thread_local! {
        static RETURNS: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    unsafe extern "C" fn returned(rax: u64, slot: *mut u64) {
        let ret = RETURNS
            .with(|s| s.borrow_mut().pop())
            .expect("a taken return");
        RETURNED.lock().unwrap().push((rax, ret));
        // SAFETY: the stub's slot.
        unsafe { *slot = ret };
    }

    /// Code of ours near `to`: `bytes` at its start.
    fn code_page(to: usize, bytes: &[u8]) -> usize {
        let page = crate::console_insn::near(to).unwrap();
        // SAFETY: our fresh memory, readable, writable and executable.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), page as *mut u8, bytes.len()) };
        page
    }

    #[test]
    fn an_entry_hook_sees_the_arguments_and_the_return() {
        // push rsi; push rdi; push rbx; sub rsp,0x20 | lea rax,[rcx+rdx] |
        // add rsp,0x20; pop rbx; pop rdi; pop rsi; ret
        let prologue = [0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20];
        let mut code = prologue.to_vec();
        code.extend([
            0x48, 0x8D, 0x04, 0x11, 0x48, 0x83, 0xC4, 0x20, 0x5B, 0x5F, 0x5E, 0xC3,
        ]);
        let entry = code_page(take_return as *const () as usize, &code);
        STUB.store(after_stub(returned, entry).unwrap(), Ordering::Relaxed);
        // Wrong bytes: refused, nothing changed.
        // SAFETY: our page, not running.
        assert!(
            unsafe {
                hook_entry(
                    entry,
                    &[0x55, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20],
                    take_return,
                )
            }
            .is_err()
        );
        // SAFETY: as above: refused, so the bytes are as they were.
        assert_eq!(
            unsafe { std::slice::from_raw_parts(entry as *const u8, 7) },
            &prologue
        );
        // SAFETY: our page, not running.
        unsafe { hook_entry(entry, &prologue, take_return) }.unwrap();
        // SAFETY: our executable page with that two-argument Win64 routine.
        let f: extern "C" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(entry) };
        ENTRY_SEEN.lock().unwrap().clear();
        RETURNED.lock().unwrap().clear();
        assert_eq!(f(40, 2), 42);
        assert_eq!(f(7, 8), 15);
        let seen = ENTRY_SEEN.lock().unwrap().clone();
        assert_eq!((seen[0].rcx, seen[0].rdx), (40, 2));
        let back = RETURNED.lock().unwrap().clone();
        assert_eq!(back.iter().map(|b| b.0).collect::<Vec<_>>(), [42, 15]);
        assert_eq!(back[0].1, seen[0].ret);
    }

    static AS_SEEN: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn note_first(regs: *mut Regs) {
        // SAFETY: the thunk's saved registers.
        AS_SEEN.store(unsafe { (*regs).rcx } as usize, Ordering::Relaxed);
    }

    #[test]
    fn a_prologue_that_reads_relative_to_itself_is_hooked_with_the_read_made_absolute() {
        // mov rax,[rip+9] | add rax,rcx; ret | padding to 16 | the qword read
        let prologue = [0x48, 0x8B, 0x05, 0x09, 0, 0, 0];
        let mut code = prologue.to_vec();
        code.extend([0x48, 0x01, 0xC8, 0xC3]);
        code.extend([0xCC; 5]);
        code.extend(0x1122_3344_5566_7788u64.to_le_bytes());
        let entry = code_page(note_first as *const () as usize, &code);
        // mov rax, [entry + 16], from anywhere.
        let mut instead = vec![0x48, 0xA1];
        instead.extend(((entry + 16) as u64).to_le_bytes());
        // Wrong bytes: refused, nothing changed.
        // SAFETY: our page, not running.
        assert!(unsafe { hook_entry_as(entry, &[0x48, 0x8B, 0x05, 0x0A, 0, 0, 0], &instead, note_first) }.is_err());
        // SAFETY: as above: refused, so the bytes are as they were.
        assert_eq!(unsafe { std::slice::from_raw_parts(entry as *const u8, 7) }, &prologue);
        // SAFETY: our page, not running.
        unsafe { hook_entry_as(entry, &prologue, &instead, note_first) }.unwrap();
        // SAFETY: our executable page with that one-argument Win64 routine.
        let f: extern "C" fn(u64) -> u64 = unsafe { std::mem::transmute(entry) };
        assert_eq!(f(5), 0x1122_3344_5566_778D);
        assert_eq!(AS_SEEN.load(Ordering::Relaxed), 5);
        assert_eq!(f(0x10), 0x1122_3344_5566_7798);
        assert_eq!(AS_SEEN.load(Ordering::Relaxed), 0x10);
    }

    #[test]
    fn a_call_is_recognised_by_its_bytes() {
        let site = 0x1_4000_1000usize;
        let target = 0x1_4000_1040usize;
        let mut code = vec![0xE8];
        code.extend(((target - site - 5) as i32).to_le_bytes());
        assert!(is_call_to(&code, site, target));
        assert!(!is_call_to(&code, site, target + 1));
        assert!(!is_call_to(&code[..4], site, target));
        code[0] = 0xE9;
        assert!(!is_call_to(&code, site, target));
    }

    static CALL_SEEN: Mutex<Vec<Regs>> = Mutex::new(Vec::new());

    unsafe extern "C" fn record_call(regs: *mut Regs) {
        // SAFETY: the thunk's saved registers.
        let r = unsafe { &*regs };
        CALL_SEEN.lock().unwrap().push(*r);
    }

    extern "C" fn four(a: u64, b: u64, c: u64, d: u64) -> u64 {
        a * 1000 + b * 100 + c * 10 + d
    }

    #[test]
    fn a_redirected_call_runs_the_routine_then_the_target() {
        let target = four as *const () as usize;
        // sub rsp,0x28 | call target | add rsp,0x28; ret
        let code = [
            0x48, 0x83, 0xEC, 0x28, 0xE8, 0, 0, 0, 0, 0x48, 0x83, 0xC4, 0x28, 0xC3,
        ];
        let page = code_page(target, &code);
        let site = page + 4;
        let rel = rel32(site + 5, target).unwrap();
        // SAFETY: our fresh memory, readable, writable and executable.
        unsafe { std::ptr::copy_nonoverlapping(rel.as_ptr(), (site + 1) as *mut u8, 4) };
        // Wrong target: refused, nothing changed.
        // SAFETY: our page, not running.
        assert!(unsafe { redirect_call(site, target + 1, record_call) }.is_err());
        // SAFETY: our page, not running.
        unsafe { redirect_call(site, target, record_call) }.unwrap();
        // SAFETY: our executable page with that four-argument Win64 routine.
        let f: extern "C" fn(u64, u64, u64, u64) -> u64 = unsafe { std::mem::transmute(page) };
        CALL_SEEN.lock().unwrap().clear();
        assert_eq!(f(1, 2, 3, 4), 1234);
        assert_eq!(f(5, 6, 7, 8), 5678);
        let seen = CALL_SEEN.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert_eq!(
            (seen[0].rcx, seen[0].rdx, seen[0].r8, seen[0].r9),
            (1, 2, 3, 4)
        );
        assert_eq!(seen[0].ret as usize, site + 5);
        assert_eq!((seen[1].rcx, seen[1].r9), (5, 8));
    }

    static RETURNING_SEEN: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn count_call(_regs: *mut Regs) {
        RETURNING_SEEN.fetch_add(1, Ordering::Relaxed);
    }

    /// `call target` then `add rax, rbx`, with rbx = 7: the site's call
    /// gives the value asked for and the other registers stay.
    #[test]
    fn a_call_made_to_return_a_value_keeps_the_other_registers() {
        let target = four as *const () as usize;
        // push rbx | mov ebx, 7 | sub rsp,0x20 | call target | add rsp,0x20 | add rax, rbx | pop rbx | ret
        let code = [
            0x53, 0xBB, 7, 0, 0, 0, 0x48, 0x83, 0xEC, 0x20, 0xE8, 0, 0, 0, 0, 0x48, 0x83, 0xC4, 0x20, 0x48,
            0x01, 0xD8, 0x5B, 0xC3,
        ];
        for counted in [false, true] {
            let page = code_page(target, &code);
            let site = page + 10;
            let rel = rel32(site + 5, target).unwrap();
            // SAFETY: our fresh memory, readable, writable and executable.
            unsafe { std::ptr::copy_nonoverlapping(rel.as_ptr(), (site + 1) as *mut u8, 4) };
            // SAFETY: our executable page with that four-argument Win64 routine.
            let f: extern "C" fn(u64, u64, u64, u64) -> u64 = unsafe { std::mem::transmute(page) };
            assert_eq!(f(1, 2, 3, 4), 1241);
            let before = counted.then_some(count_call as Before);
            // Wrong target: refused, nothing changed.
            // SAFETY: our page, not running.
            assert!(unsafe { call_returning(site, target + 1, 100, before) }.is_err());
            assert_eq!(f(1, 2, 3, 4), 1241);
            // SAFETY: our page, not running.
            unsafe { call_returning(site, target, 100, before) }.unwrap();
            let seen = RETURNING_SEEN.load(Ordering::Relaxed);
            assert_eq!(f(1, 2, 3, 4), 107);
            assert_eq!(f(5, 6, 7, 8), 107);
            assert_eq!(RETURNING_SEEN.load(Ordering::Relaxed) - seen, if counted { 2 } else { 0 });
        }
    }

    static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

    extern "system" fn one_more(x: u64) -> u64 {
        // SAFETY: the trampoline `replace` returned, of the routine below.
        let original: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Relaxed)) };
        original(x) + 1
    }

    #[test]
    fn a_replaced_function_runs_ours_which_can_call_it_as_it_was() {
        // push rbx; push rsi; push rdi; push r12 (5 bytes); pop r12; pop rdi;
        // pop rsi; pop rbx; mov rax, rcx; shl rax, 1; ret: twice its argument.
        let code = [
            0x53, 0x56, 0x57, 0x41, 0x54, 0x41, 0x5C, 0x5F, 0x5E, 0x5B, 0x48, 0x89, 0xC8, 0x48, 0xD1, 0xE0, 0xC3,
        ];
        // Near the test binary, as the other tests' pages: the thunks' room is placed near the
        // first hooked entry, and on Windows the binary loads far above 0x1_4000_0000 (a page
        // there was out of the room's rel32 reach; under Wine the binary loads there).
        let page = code_page(one_more as *const () as usize, &code);
        // SAFETY: our executable page with that one-argument Win64 routine.
        let f: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(page) };
        assert_eq!(f(21), 42);
        // Other bytes: refused, nothing changed.
        // SAFETY: our page, not running.
        assert!(unsafe { replace(page, &[0x53, 0x56, 0x57, 0x41, 0x55], one_more as *const () as usize) }.is_err());
        assert_eq!(f(21), 42);
        // SAFETY: our page, not running; `one_more` has its convention.
        let original = unsafe { replace(page, &code[..5], one_more as *const () as usize) }.unwrap();
        ORIGINAL.store(original, Ordering::Relaxed);
        assert_eq!(f(21), 43);
        assert_eq!(f(5), 11);
    }

    /// A local the compiler places at a 16-byte boundary of the frame it
    /// assumes: off by 8 if the routine was called on a misaligned stack.
    #[repr(align(16))]
    struct Sixteen([u64; 2]);

    static INSIDE_SEEN: Mutex<Vec<(u64, u64, bool)>> = Mutex::new(Vec::new());

    unsafe extern "C" fn note_inside(regs: *mut Regs) {
        let probe = Sixteen([1, 2]);
        let at = std::hint::black_box(&probe.0) as *const [u64; 2] as usize;
        // SAFETY: the thunk's saved registers.
        let r = unsafe { &*regs };
        INSIDE_SEEN
            .lock()
            .unwrap()
            .push((r.rcx, r.rdx, at.is_multiple_of(16)));
    }

    #[test]
    fn a_hook_inside_a_function_runs_the_routine_on_an_aligned_stack() {
        // The hooked instructions: lea rax, [rcx+rdx]; inc rax.
        let site_bytes = [0x48, 0x8D, 0x04, 0x11, 0x48, 0xFF, 0xC0];
        // sub rsp,0x28 (the stack 16-byte aligned at the site), or push
        // rsi; sub rsp,0x28 (8 past a boundary); the site; then back.
        let frames: [(&[u8], &[u8]); 2] = [
            (&[0x48, 0x83, 0xEC, 0x28], &[0x48, 0x83, 0xC4, 0x28, 0xC3]),
            (
                &[0x56, 0x48, 0x83, 0xEC, 0x28],
                &[0x48, 0x83, 0xC4, 0x28, 0x5E, 0xC3],
            ),
        ];
        for (enter, leave) in frames {
            let mut code = enter.to_vec();
            code.extend(site_bytes);
            code.extend(leave);
            let page = code_page(note_inside as *const () as usize, &code);
            let site = page + enter.len();
            // SAFETY: our executable page with that two-argument Win64 routine.
            let f: extern "C" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(page) };
            assert_eq!(f(40, 2), 43);
            // Other bytes: refused, nothing changed.
            // SAFETY: our page, not running.
            assert!(
                unsafe {
                    hook_inside(
                        site,
                        &[0x48, 0x8D, 0x04, 0x11, 0x48, 0xFF, 0xC8],
                        note_inside,
                    )
                }
                .is_err()
            );
            // SAFETY: as above: refused, so the bytes are as they were.
            assert_eq!(
                unsafe { std::slice::from_raw_parts(site as *const u8, 7) },
                &site_bytes
            );
            // SAFETY: our page, not running.
            unsafe { hook_inside(site, &site_bytes, note_inside) }.unwrap();
            INSIDE_SEEN.lock().unwrap().clear();
            assert_eq!(f(40, 2), 43);
            assert_eq!(f(7, 8), 16);
            let seen = INSIDE_SEEN.lock().unwrap().clone();
            assert_eq!(
                seen,
                vec![(40, 2, true), (7, 8, true)],
                "frame {enter:02x?}"
            );
        }
    }

    #[test]
    fn a_call_stub_stands_for_the_instructions_it_covers() {
        // mov eax, ecx; add eax, 0x11223344 (5); nop; nop; ret: arg + 0x11223344.
        let code = [0x89, 0xC8, 0x05, 0x44, 0x33, 0x22, 0x11, 0x90, 0x90, 0xC3];
        let page = code_page(four as *const () as usize, &code);
        // SAFETY: our executable page with that one-argument Win64 routine.
        let f: extern "C" fn(u32) -> u32 = unsafe { std::mem::transmute(page) };
        assert_eq!(f(1), 0x1122_3345);
        // lea eax, [rcx + 7]; ret: the stub adds 7 in place of the five bytes and the two nops.
        let stub = [0x8D, 0x41, 0x07, 0xC3];
        // Other bytes: refused, nothing changed.
        // SAFETY: our page, not running.
        assert!(unsafe { call_stub(page + 2, &[0x05, 0x44, 0x33, 0x22, 0x12], &stub) }.is_err());
        assert_eq!(f(1), 0x1122_3345);
        // Fewer than five bytes: refused.
        // SAFETY: as above.
        assert!(unsafe { call_stub(page + 7, &[0x90, 0x90], &stub) }.is_err());
        // SAFETY: our page, not running; the stub leaves what the code after it needs (eax).
        unsafe { call_stub(page + 2, &code[2..9], &stub) }.unwrap();
        // SAFETY: our page, just written.
        let now = unsafe { std::slice::from_raw_parts((page + 2) as *const u8, 8) };
        assert_eq!((now[0], &now[5..]), (0xE8, &[0x90, 0x90, 0xC3][..]));
        assert_eq!(f(1), 8);
        assert_eq!(f(35), 42);
    }

    #[test]
    fn a_prologue_shorter_than_a_jump_is_refused() {
        // SAFETY: hook_entry reads the length it is given, then refuses.
        let short = unsafe { hook_entry(0x1_4000_1000, &[0x55, 0x57, 0x53, 0x48], take_return) };
        assert!(short.is_err());
    }
}
