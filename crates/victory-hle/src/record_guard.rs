//! The title's record sets kept from passing their 16-bit capacity
//! (`VICTORY_RECORD_GUARD`, on by default as at the source; `=0` leaves the
//! title's code as it is; a `VICTORY_AB` switch in a diagnostics build, the
//! hook then in place on both sides). Issue #135 point 3.
//!
//! A record set is 0x30 bytes: its buffer (+8), its record count (+0x24),
//! the bytes its records use (+0x26) and its capacity (+0x28), u16 each.
//! Its records lie at the top of its buffer, the newest first, each with
//! its size and type at its bytes +0xE and +0xF (type 0: dead). The set
//! grows with a capacity computed in 32 bits but stored in 16 (the grow's
//! `mov [r14+28h], di` at +0x4da2eb0), so a set whose records pass 0xFFE0
//! bytes gets a capacity of a few bytes and its next pushes write about
//! 64 KiB below its buffer: memory corrupted, a crash later. The title's
//! compaction drops dead and duplicate records, but keeps every type-0x1A
//! record (`cmp bl, 1Ah; je` at +0x4e4e59e), so a set of those holds every
//! one pushed since its last clear: 1,365 of 0x30 bytes reach the limit.
//!
//! The type-0x1A pusher (+0x4e4e010, `(set, ..) -> record`) cannot refuse a
//! push, so at its entry, when the push would take the set's used bytes
//! past [`NEAR`] and its live records are that many too, the oldest live
//! records are killed with the title's own kill (+0x4e4e790, as its dedup
//! does) until the live bytes are at most [`KEEP`], the title's compaction
//! (+0x5296600) runs on the set, and the push goes on into a set of about
//! 680 records. A set whose record walk does not add up is left alone.
//!
//! The count line ("record guard: N record-set overflows prevented", at the
//! first and then at most every 30 s) says whether the case happens; the
//! fullest set seen is said when it passes 0x8000, 0xC000 and 0xF000 bytes,
//! which says how near it comes when it does not.
//!
//! Ported by hand from tyr0nsur/Darner e41113d2 (`DARNER_RECORD_GUARD`,
//! `apps/darner/src/record_guard.rs`), itself from Gimzzy-Larp 3.0.0
//! (`LARP_RECSET_GUARD`, `crates/larp-hle/src/recguard.rs`). The same
//! places (our image is the build Darner's table is for: every byte below
//! is compared before the hook goes in), test and remedy.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use victory_loader::callhook::{self, Regs};

/// The type-0x1A pusher, hooked at its entry: push r14, rsi, rdi, rbx;
/// sub rsp, 28h.
const PUSHER: usize = 0x4e4_e010;
const PUSHER_PROLOGUE: [u8; 9] = [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28];
/// The places the guard relies on, unchanged: (what, offset, bytes).
const PLACES: [(&str, usize, &[u8]); 8] = [
    // mov r14, r9; mov rbx, r8; mov r8b, 1Ah; mov r9b, 20h; mov rsi, rcx;
    // call (the generic push).
    (
        "pusher's body",
        0x4e4_e019,
        &[
            0x4d, 0x89, 0xce, 0x4c, 0x89, 0xc3, 0x41, 0xb0, 0x1a, 0x41, 0xb1, 0x20, 0x48, 0x89, 0xce,
            0xe8, 0x63, 0x4d, 0xf5, 0xff,
        ],
    ),
    // Its only call site.
    ("pusher's call", 0x4e4_df49, &[0xe8, 0xc2, 0x00, 0x00, 0x00]),
    // The kill: push rsi; sub rsp, 20h; movzx eax, word [rcx+0Ch]; test eax,
    // 1000h; jne (release); and eax, 0EFFFh.
    (
        "kill",
        KILL,
        &[
            0x56, 0x48, 0x83, 0xec, 0x20, 0x0f, 0xb7, 0x41, 0x0c, 0xa9, 0x00, 0x10, 0x00, 0x00, 0x75,
            0x1a, 0x25, 0xff, 0xef, 0x00, 0x00,
        ],
    ),
    // mov dword [rcx+8], 0; mov byte [rcx+0Fh], 0; mov [rcx+0Ch], ax.
    (
        "kill's clear",
        0x4e4_e7a5,
        &[0xc7, 0x41, 0x08, 0x00, 0x00, 0x00, 0x00, 0xc6, 0x41, 0x0f, 0x00, 0x66, 0x89, 0x41, 0x0c],
    ),
    // mov rsi, rcx; call (the release).
    ("kill's release", 0x4e4_e7ba, &[0x48, 0x89, 0xce, 0xe8, 0xde, 0x34, 0xf8, 0xff]),
    // The compaction: push rbp, r15, r14, r13, r12, rsi, rdi, rbx; sub rsp, 18h.
    (
        "compaction",
        COMPACT,
        &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x18],
    ),
    // The grow's mov [r14+8], rbx; mov [r14+28h], di: the 16-bit store.
    ("grow's 16-bit store", 0x4da_2eac, &[0x49, 0x89, 0x5e, 0x08, 0x66, 0x41, 0x89, 0x7e, 0x28]),
    // The dedup's cmp bl, 1Ah; je (keep).
    ("dedup's keep", 0x4e4_e59e, &[0x80, 0xfb, 0x1a, 0x74, 0xb8]),
];
const KILL: usize = 0x4e4_e790;
const COMPACT: usize = 0x529_6600;

/// In a set: the buffer, the count, the bytes used, the capacity.
const BASE_AT: usize = 8;
const COUNT_AT: usize = 0x24;
const USED_AT: usize = 0x26;
const CAP_AT: usize = 0x28;
/// In a record: its size and its type.
const SIZE_AT: usize = 0xe;
const TYPE_AT: usize = 0xf;

/// A push is near the limit when it would take the set's used bytes past
/// this.
const NEAR: u32 = 0xff00;
/// The oldest live records are killed down to this many live bytes.
const KEEP: u32 = 0x8000;
/// A type-0x1A record's size, which each push adds.
const PUSH: u32 = 0x30;
/// The least time between two count lines.
const LINE_EVERY_MS: u64 = 30_000;

/// The image's base, once the hook is in.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// Overflows prevented, records killed for them, sets near the limit whose
/// walk did not add up (left alone), and remedies whose set did not add up
/// after or is still near (must stay 0).
static PREVENTED: AtomicU64 = AtomicU64::new(0);
static KILLED: AtomicU64 = AtomicU64::new(0);
static BROKEN: AtomicU64 = AtomicU64::new(0);
static AFTER_BAD: AtomicU64 = AtomicU64::new(0);
/// Pushes that would have been remedied, in `VICTORY_AB`'s phases with the
/// guard off (the title as it is: the set overflows).
static PASSED_OFF: AtomicU64 = AtomicU64::new(0);
/// The most bytes used seen in a set at a push, and the marks said so far.
static FULLEST: AtomicU64 = AtomicU64::new(0);
/// When the last count line was written (ms since [`START`] + 1; 0: none).
static LAST_LINE: AtomicU64 = AtomicU64::new(0);
static START: OnceLock<Instant> = OnceLock::new();

thread_local! {
    /// Inside the remedy: a push it causes is not looked at again.
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

/// The title's kill `(record)` and compaction `(set)`.
type TitleFn = unsafe extern "system" fn(u64);

/// A set's header, as far as the guard reads it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Head {
    base: u64,
    count: u16,
    used: u16,
    cap: u16,
}

impl Head {
    fn from(b: &[u8; 0x30]) -> Head {
        let u16_at = |at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
        let mut base = [0; 8];
        base.copy_from_slice(&b[BASE_AT..BASE_AT + 8]);
        Head {
            base: u64::from_le_bytes(base),
            count: u16_at(COUNT_AT),
            used: u16_at(USED_AT),
            cap: u16_at(CAP_AT),
        }
    }
}

/// The records of `h` from the newest (`base + cap - used`) to the oldest:
/// (address, size, type), each record's first 16 bytes read by `rd`.
/// `None` when the walk does not add up: a size below 0x10, a type above
/// 0x24, a record past `base + cap`, or sizes not summing to `used`.
fn records(h: &Head, rd: impl Fn(u64) -> [u8; 16]) -> Option<Vec<(u64, u8, u8)>> {
    if h.cap == 0
        || h.used > h.cap
        || h.base < 1 << 16
        || h.base >= 1 << 47
        || u32::from(h.count) * 0x10 > u32::from(h.used)
    {
        return None;
    }
    let end = h.base + u64::from(h.cap);
    let mut pos = end - u64::from(h.used);
    let mut v = Vec::with_capacity(usize::from(h.count));
    for _ in 0..h.count {
        if pos + 0x10 > end {
            return None;
        }
        let r = rd(pos);
        let (size, ty) = (r[SIZE_AT], r[TYPE_AT]);
        if size < 0x10 || ty > 0x24 || pos + u64::from(size) > end {
            return None;
        }
        v.push((pos, size, ty));
        pos += u64::from(size);
    }
    (pos == end).then_some(v)
}

/// The live bytes of `recs` (type 0 is dead).
fn live(recs: &[(u64, u8, u8)]) -> u32 {
    recs.iter().filter(|r| r.2 != 0).map(|r| u32::from(r.1)).sum()
}

/// Which records to kill, the oldest live first, so that the live bytes
/// are at most `keep`: their addresses, and the live bytes left.
fn oldest_to_kill(recs: &[(u64, u8, u8)], keep: u32) -> (Vec<u64>, u32) {
    let mut left = live(recs);
    let mut kill = Vec::new();
    for &(at, size, ty) in recs.iter().rev() {
        if left <= keep {
            break;
        }
        if ty != 0 {
            kill.push(at);
            left -= u32::from(size);
        }
    }
    (kill, left)
}

/// What a push into `h` asks of the guard: `None` when it stays under the
/// limit, or when the dead records the title's own compaction reclaims at
/// its next grow are enough; else the records to kill. `Err` when the set
/// is near but its walk does not add up.
fn plan(h: &Head, rd: impl Fn(u64) -> [u8; 16]) -> Result<Option<Vec<u64>>, ()> {
    if u32::from(h.used) + PUSH <= NEAR {
        return Ok(None);
    }
    let recs = records(h, rd).ok_or(())?;
    if live(&recs) + PUSH <= NEAR {
        return Ok(None);
    }
    Ok(Some(oldest_to_kill(&recs, KEEP).0))
}

/// The header of the set at `c`.
///
/// # Safety
/// `c` is a set the title is pushing into on this thread.
unsafe fn head(c: u64) -> Head {
    // SAFETY: the caller's promise.
    Head::from(&unsafe { std::ptr::read_volatile(c as *const [u8; 0x30]) })
}

/// A record's first 16 bytes, inside the set's buffer (`records` checks
/// each place against `base + cap` first).
fn record_bytes(at: u64) -> [u8; 16] {
    // SAFETY: inside the buffer of the set being pushed into on this thread.
    unsafe { std::ptr::read_volatile(at as *const [u8; 16]) }
}

fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Whether the guard acts now: its `VICTORY_AB` phase, else on (the hook
/// is only placed when the switch is not 0).
fn acting() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = victory_gpu::switched("VICTORY_RECORD_GUARD") {
        return on;
    }
    true
}

/// Notes the fullest set seen, said at 0x8000, 0xC000 and 0xF000 bytes.
fn note_fullest(h: &Head) {
    let used = u64::from(h.used);
    let before = FULLEST.load(Relaxed);
    if used <= before {
        return;
    }
    let before = FULLEST.fetch_max(used, Relaxed);
    for mark in [0x8000u64, 0xc000, 0xf000] {
        if before < mark && used >= mark {
            tracing::info!(
                used = format_args!("{used:#x}"),
                count = h.count,
                cap = format_args!("{:#x}", h.cap),
                "record guard: a record set of type-0x1a records passed {mark:#x} bytes (limit 0xffe0)"
            );
        }
    }
}

/// Entered at the type-0x1A pusher, rcx the set: kills the oldest live
/// records and compacts the set first when the push would take it past
/// what its 16-bit fields hold.
unsafe extern "C" fn pushing(regs: *mut Regs) {
    if BUSY.try_with(Cell::get).unwrap_or(true) {
        return;
    }
    let base = BASE.load(Relaxed);
    if base == 0 {
        return;
    }
    // SAFETY: the thunk passes its saved registers.
    let c = unsafe { (*regs).rcx };
    if c == 0 || c & 7 != 0 || c >= 1 << 47 {
        return;
    }
    // SAFETY: the set the title is pushing into on this thread.
    let h = unsafe { head(c) };
    note_fullest(&h);
    if u32::from(h.used) + PUSH <= NEAR {
        return;
    }
    if !acting() {
        if matches!(plan(&h, record_bytes), Ok(Some(_))) {
            let n = PASSED_OFF.fetch_add(1, Relaxed) + 1;
            if n <= 16 {
                tracing::warn!(
                    "record guard: {n} pushes past the limit in VICTORY_AB's phases with the guard off (the \
                     title as it is): set {c:#x} count {} used {:#x} cap {:#x}",
                    h.count,
                    h.used,
                    h.cap
                );
            }
        }
        return;
    }
    let kill = match plan(&h, record_bytes) {
        Ok(Some(kill)) => kill,
        Ok(None) => return,
        Err(()) => {
            if BROKEN.fetch_add(1, Relaxed) < 16 {
                tracing::warn!(
                    "record guard: set {c:#x} near the 16-bit limit but its records do not add up (left \
                     alone): count {} used {:#x} cap {:#x}",
                    h.count,
                    h.used,
                    h.cap
                );
            }
            return;
        }
    };
    let _ = BUSY.try_with(|b| b.set(true));
    // SAFETY: the title's own kill and compaction (their bytes compared at
    // install), on the pushing thread, on live records of this set (walked
    // in `plan`) and on the set.
    unsafe {
        let kill_fn: TitleFn = std::mem::transmute(base + KILL);
        let compact_fn: TitleFn = std::mem::transmute(base + COMPACT);
        for &at in &kill {
            kill_fn(at);
        }
        compact_fn(c);
    }
    let _ = BUSY.try_with(|b| b.set(false));
    // SAFETY: as above.
    let after = unsafe { head(c) };
    let ok = records(&after, record_bytes).is_some() && u32::from(after.used) + PUSH <= NEAR;
    if !ok && AFTER_BAD.fetch_add(1, Relaxed) < 16 {
        tracing::warn!(
            "record guard: set {c:#x} after the remedy does not add up or is still near the limit: count \
             {} used {:#x} cap {:#x} (before: count {} used {:#x} cap {:#x})",
            after.count,
            after.used,
            after.cap,
            h.count,
            h.used,
            h.cap
        );
    }
    let n = PREVENTED.fetch_add(1, Relaxed) + 1;
    let killed = KILLED.fetch_add(kill.len() as u64, Relaxed) + kill.len() as u64;
    let now = now_ms() + 1;
    let last = LAST_LINE.load(Relaxed);
    if (last == 0 || now >= last + LINE_EVERY_MS)
        && LAST_LINE.compare_exchange(last, now, Relaxed, Relaxed).is_ok()
    {
        tracing::warn!(
            "record guard: {n} record-set overflows prevented so far ({killed} oldest records dropped; sets \
             left alone {}, remedies that did not add up {} (must be 0)); this one: set {c:#x} count {} used \
             {:#x} -> count {} used {:#x}",
            BROKEN.load(Relaxed),
            AFTER_BAD.load(Relaxed),
            h.count,
            h.used,
            after.count,
            after.used
        );
    }
}

fn off() -> bool {
    std::env::var("VICTORY_RECORD_GUARD").is_ok_and(|v| v.trim() == "0")
}

/// The places whose bytes in the image of `size` bytes at `base` differ.
///
/// # Safety
/// `base` is a mapped image of `size` bytes.
unsafe fn differences(base: usize, size: usize) -> Vec<String> {
    let mut bad = Vec::new();
    let all = [("pusher", PUSHER, &PUSHER_PROLOGUE[..])].into_iter().chain(PLACES);
    for (what, rva, want) in all {
        if rva + want.len() > size {
            bad.push(format!("{what} at +{rva:#x}: past the image"));
            continue;
        }
        // SAFETY: inside the caller's mapped image.
        let got = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, want.len()) };
        if got != want {
            bad.push(format!("{what} at +{rva:#x}: {got:02x?}"));
        }
    }
    bad
}

/// Hooks the type-0x1A pusher's entry unless `VICTORY_RECORD_GUARD=0`, on
/// the retail build only and when every place's bytes are as expected
/// (nothing is written otherwise).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
pub unsafe fn install_asked(base: usize, size: usize, retail: bool) {
    const WITHOUT: &str = "a record set past 0xffe0 bytes writes below its buffer";
    if off() {
        tracing::info!("record guard: off, the title's code as it is (VICTORY_RECORD_GUARD=0)");
        return;
    }
    if !retail {
        tracing::warn!("record guard: not the build these places are for; {WITHOUT}");
        return;
    }
    // SAFETY: the caller's image.
    let bad = unsafe { differences(base, size) };
    if !bad.is_empty() {
        tracing::warn!(differs = bad.join("; "), "record guard: not placed, the image differs; {WITHOUT}");
        return;
    }
    let _ = START.get_or_init(Instant::now);
    BASE.store(base, Relaxed);
    // SAFETY: the caller's promise; `hook_entry` compares the prologue again
    // (whole instructions, no relative operand).
    if let Err(e) = unsafe { callhook::hook_entry(base + PUSHER, &PUSHER_PROLOGUE, pushing) } {
        BASE.store(0, Relaxed);
        tracing::warn!(error = %e, "record guard: not placed; {WITHOUT}");
        return;
    }
    tracing::info!(
        "record guard: on (VICTORY_RECORD_GUARD=0 turns it off): at the type-0x1a pusher +{PUSHER:#x}, a push \
         past {NEAR:#x} live bytes drops the set's oldest records to {KEEP:#x} and compacts it first"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A set of `n` type-0x1A records (newest first) in a buffer of `cap`
    /// bytes at 0x10_0000.
    fn set(n: usize, cap: u16) -> (Vec<u8>, Head) {
        let mut buf = vec![0u8; usize::from(cap)];
        let used = n * 0x30;
        let start = usize::from(cap) - used;
        for i in 0..n {
            buf[start + i * 0x30 + SIZE_AT] = 0x30;
            buf[start + i * 0x30 + TYPE_AT] = 0x1a;
        }
        (buf, Head { base: 0x10_0000, count: n as u16, used: used as u16, cap })
    }

    fn rd(buf: &[u8], base: u64) -> impl Fn(u64) -> [u8; 16] + '_ {
        move |at| {
            let o = (at - base) as usize;
            buf[o..o + 16].try_into().unwrap()
        }
    }

    #[test]
    fn the_header_is_read_at_its_offsets() {
        let mut b = [0u8; 0x30];
        b[8..16].copy_from_slice(&0x1234_5678_9abcu64.to_le_bytes());
        b[0x24..0x2a].copy_from_slice(&[3, 0, 0x90, 0, 0xe0, 0]);
        assert_eq!(Head::from(&b), Head { base: 0x1234_5678_9abc, count: 3, used: 0x90, cap: 0xe0 });
    }

    #[test]
    fn a_set_under_the_limit_is_left_alone() {
        let (buf, h) = set(1000, 0xffe0);
        assert_eq!(plan(&h, rd(&buf, h.base)), Ok(None));
    }

    /// 1,364 records: the next push passes 0xFF00 bytes; the oldest are
    /// killed down to 0x8000 live bytes.
    #[test]
    fn a_full_set_loses_its_oldest_half() {
        let (buf, h) = set(1364, 0xffe0);
        let recs = records(&h, rd(&buf, h.base)).unwrap();
        let kill = plan(&h, rd(&buf, h.base)).unwrap().unwrap();
        let (_, left) = oldest_to_kill(&recs, KEEP);
        assert!(left <= KEEP && left + 0x30 > KEEP);
        assert_eq!(kill[0], recs.last().unwrap().0, "the oldest first");
        assert_eq!(kill.len() + (left / 0x30) as usize, 1364);
    }

    /// Near the limit but mostly dead: the title's own compaction will do.
    #[test]
    fn dead_records_are_left_to_the_title() {
        let (mut buf, h) = set(1364, 0xffe0);
        let start = 0xffe0 - 1364 * 0x30;
        for i in 0..700 {
            buf[start + i * 0x30 + TYPE_AT] = 0;
        }
        assert_eq!(plan(&h, rd(&buf, h.base)), Ok(None));
    }

    #[test]
    fn a_set_that_does_not_add_up_is_refused() {
        let (mut buf, h) = set(1364, 0xffe0);
        buf[0xffe0 - 1364 * 0x30 + 0x30 + SIZE_AT] = 0x08;
        assert_eq!(plan(&h, rd(&buf, h.base)), Err(()));
        let (buf, mut h) = set(10, 0x200);
        h.count = 11;
        assert!(records(&h, rd(&buf, h.base)).is_none());
    }

    /// The places hang together as in Darner's table test: the call site
    /// calls the pusher, the body follows the hooked entry, the kill's two
    /// pieces are one run and its `jne` leads to the release; none overlaps
    /// another.
    #[test]
    fn the_places_hang_together() {
        let at = |name: &str| PLACES.iter().find(|p| p.0 == name).unwrap();
        let call = at("pusher's call");
        let rel = i32::from_le_bytes(call.2[1..5].try_into().unwrap()) as i64;
        assert_eq!((call.1 + 5) as i64 + rel, PUSHER as i64);
        assert_eq!(at("pusher's body").1, PUSHER + PUSHER_PROLOGUE.len());
        let kill = at("kill");
        assert_eq!(at("kill's clear").1, kill.1 + kill.2.len());
        assert_eq!(kill.2[0xe], 0x75);
        assert_eq!(kill.1 + 0x10 + kill.2[0xf] as usize, at("kill's release").1);
        let mut all: Vec<(usize, usize)> = PLACES.iter().map(|p| (p.1, p.2.len())).collect();
        all.push((PUSHER, PUSHER_PROLOGUE.len()));
        for (i, &(a, la)) in all.iter().enumerate() {
            for &(b, lb) in &all[i + 1..] {
                assert!(a + la <= b || b + lb <= a, "{a:#x} and {b:#x}");
            }
        }
    }
}
