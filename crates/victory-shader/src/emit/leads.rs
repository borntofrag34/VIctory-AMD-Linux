//! How many programs some translator changes touch (issue #68's leads 5 and 6, their step 0;
//! leads 1 to 4 counted 0 programs and were left out): a diagnostic that changes nothing in
//! what is translated.
//!
//! `VICTORY_SHADER_LEADS=1` turns it on. Each translation ([`super::translate`]) then notes
//! the cases of [`Lead`] its program meets, once a program however often its stages run
//! (second tries and other forms included). `victory shaders` prints, after its own count,
//! one line per case: the number of programs, the case, and one such program by the first 16
//! hex digits of its container's BLAKE3 (as the command names its examples). The first time a
//! program meets a case a `SHADER-LEAD <tag> <hash>` line goes to stderr too, for a list of
//! the programs.
//!
//! The switch reads no setting of the translation, so it is not part of the shader cache's
//! key: run it over an empty cache (a cache of the same build serves its entries without
//! translating them).

use std::collections::HashSet;
use std::sync::Mutex;

/// A case one of the leads changes the translation of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lead {
    /// 5: `scalar_execz_splits` finds an arm in a compute program without `s_barrier`.
    ExeczScalar,
    /// 6: `norm_quotient` (UNORM and SNORM codes of 2 to 16 bits).
    NormQuotient,
}

/// Every case, in the order they are printed: its tag and its text.
const CASES: [(Lead, &str, &str); 2] = [
    (Lead::ExeczScalar, "5a", "scalar_execz_splits: a numeric SGPR set under execz, read after EXEC is restored"),
    (Lead::NormQuotient, "6a", "norm_quotient (UNORM/SNORM 2-16 bits)"),
];

/// Whether programs are counted (`VICTORY_SHADER_LEADS=1`).
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SHADER_LEADS").is_some_and(|v| v == "1"))
}

thread_local! {
    /// The program this thread translates: the first 8 bytes of its container's BLAKE3.
    static PROGRAM: std::cell::Cell<Option<[u8; 8]>> = const { std::cell::Cell::new(None) };
}

/// Per case, the programs that met it, and the first of them.
static SEEN: Mutex<Vec<(HashSet<[u8; 8]>, Option<[u8; 8]>)>> = Mutex::new(Vec::new());

/// Names the program a translation of `container` on this thread is of, until the guard
/// goes; nothing when counting is off.
pub(crate) fn program(container: &[u8]) -> Option<impl Drop> {
    struct Restore(Option<[u8; 8]>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PROGRAM.set(self.0);
        }
    }
    if !enabled() {
        return None;
    }
    let hash = blake3::hash(container);
    let mut key = [0; 8];
    key.copy_from_slice(&hash.as_bytes()[..8]);
    Some(Restore(PROGRAM.replace(Some(key))))
}

fn hex(key: [u8; 8]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

/// Notes that the program this thread translates meets `lead`.
pub(crate) fn hit(lead: Lead) {
    if !enabled() {
        return;
    }
    let key = PROGRAM.get().unwrap_or_default();
    let at = CASES.iter().position(|c| c.0 == lead).unwrap_or(0);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() < CASES.len() {
        seen.resize_with(CASES.len(), Default::default);
    }
    let (programs, first) = &mut seen[at];
    if programs.insert(key) {
        first.get_or_insert(key);
        eprintln!("SHADER-LEAD {} {}", CASES[at].1, hex(key));
    }
}

/// Each case as `#68.<tag> <text>`, with the number of programs that met it and the first
/// of them (empty when none did); nothing when counting is off.
pub fn counts() -> Vec<(String, usize, String)> {
    if !enabled() {
        return Vec::new();
    }
    let seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    CASES
        .iter()
        .enumerate()
        .map(|(n, &(_, tag, text))| {
            let what = format!("#68.{tag} {text}");
            match seen.get(n) {
                Some((programs, first)) => (what, programs.len(), first.map(hex).unwrap_or_default()),
                None => (what, 0, String::new()),
            }
        })
        .collect()
}
