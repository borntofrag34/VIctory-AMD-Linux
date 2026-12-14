//! Root views a shader reads that are bound to nothing (diagnostics,
//! issue #135): a root CBV the title did not set, a root CBV whose title
//! address has no host copy behind it, and the stride table of a shader
//! that picks buffers by index while no view heap is set. Each leaves the
//! root parameter as it was (undefined: old contents or a fault). Counted
//! since the start, with the first slot and program seen for each, for the
//! periodic report ([`line`]); the counts are taken only in the branches
//! where a view is left unbound.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Which root view was left unbound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gap {
    /// A root CBV the title did not set.
    CbvUnset = 0,
    /// A root CBV at a title address with no host copy behind it.
    CbvNoCopy = 1,
    /// The stride and offset table of a shader that picks buffers from the
    /// view heap, without a view heap set.
    StridesNoHeap = 2,
}

static COUNT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// The first slot and program hash seen for each.
static FIRST: [OnceLock<(u8, String)>; 3] = [const { OnceLock::new() }; 3];

/// A root view left unbound at `slot` for the program `hash`.
pub(crate) fn count(gap: Gap, slot: u8, hash: &str) {
    let i = gap as usize;
    COUNT[i].fetch_add(1, Relaxed);
    if FIRST[i].get().is_none() {
        let _ = FIRST[i].set((slot, hash.to_owned()));
    }
}

/// The counts since the start, by [`Gap`].
pub(crate) fn counts() -> [u64; 3] {
    [0, 1, 2].map(|i| COUNT[i].load(Relaxed))
}

/// The report's line.
pub(crate) fn line() -> String {
    let [unset, no_copy, strides] = counts();
    let first = |i: usize| match FIRST[i].get() {
        Some((slot, hash)) => format!(" (first: slot {slot}, {hash})"),
        None => String::new(),
    };
    format!(
        "root views left unbound, since the start: {unset} root CBVs the title did not set{}, \
         {no_copy} root CBVs without a host copy{}, {strides} stride tables without a view heap{} (issue #135)",
        first(0),
        first(1),
        first(2)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_each_gap_apart_and_keeps_the_first() {
        let before = counts();
        count(Gap::CbvUnset, 3, "aaaa");
        count(Gap::CbvUnset, 5, "bbbb");
        count(Gap::StridesNoHeap, 30, "cccc");
        let after = counts();
        assert_eq!(after[0] - before[0], 2);
        assert_eq!(after[1] - before[1], 0);
        assert_eq!(after[2] - before[2], 1);
        let text = line();
        assert!(text.starts_with("root views left unbound, since the start: "));
        assert!(text.contains("root CBVs the title did not set (first: slot 3, aaaa)"));
        assert!(text.contains("stride tables without a view heap (first: slot 30, cccc)"));
        assert!(text.contains("root CBVs without a host copy, "));
    }
}
