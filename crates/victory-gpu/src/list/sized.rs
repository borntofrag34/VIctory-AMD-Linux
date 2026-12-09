//! Host lists taken again by the size of what they recorded
//! (`VICTORY_LIST_BY_SIZE=1`, off by default; issue #131).
//!
//! Why: the host driver's command buffer behind a host list starts with
//! 80 KiB of command stream and doubles it each time a recording overflows;
//! its reset keeps the last, largest piece and frees the others (RADV,
//! `radv_amdgpu_cs_grow` and `radv_amdgpu_cs_reset`). So a host list only
//! ever grows, and each growth is a piece of card memory freed at its next
//! reset. On amdgpu that free is an unmap every later submission of the
//! process queues behind (kernel trace of run cmp-i131-k1-ktrace: 88 % of
//! what held the pool's compute jobs). The title makes some 200 recordings a
//! frame, a dozen of them large, and host lists were taken again in the order
//! they came back: a large recording fell on any of some 2,000 host lists and
//! each grew in its turn, about 3,000 pieces freed in a run of the boat save.
//!
//! With the switch a host list remembers the largest recording it held
//! ([`crate::host::HostList::carried`], in words of a written-down stream),
//! idle host lists are told apart by [`class`] of that, and a recording
//! takes one of the smallest class that suffices for its size ([`pick`]).
//! Its size is known when all of it is written down before its translation
//! begins, which is so for nine recordings in ten (they close under 1,024
//! words, in one piece); a recording handed over in pieces is one of the
//! large ones, how large is not known, and it takes the largest host list
//! there is. The large recordings then go round among the few host lists
//! that have grown, and the others stay small. And a list of ours that the
//! title's calls are translated into no longer holds a spare host list from
//! its submission to its next recording (a thousand of them did): all that
//! are idle are in one place to be chosen from.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Classes of size: [`class`] is below this.
pub(crate) const CLASSES: usize = 6;

/// Words of a written-down stream under which a recording is of class 0;
/// each class above holds twice the one below, as the driver's pieces double.
const BASE: u32 = 2048;

/// Whether host lists are taken again by size (`VICTORY_LIST_BY_SIZE=1`; off
/// unless set, and only with written-down lists, `VICTORY_THIN=1`): a list of
/// ours the title's calls are translated into then holds no host list between
/// its submission and its next recording, and takes one of the wanted class
/// when that begins. `=2`, to tell the two apart in a measurement: so, but
/// the host list is the last one that came back, whatever its size.
pub(crate) fn mode() -> u8 {
    static ON: OnceLock<u8> = OnceLock::new();
    *ON.get_or_init(|| {
        let mode = match std::env::var("VICTORY_LIST_BY_SIZE").as_deref().map(str::trim) {
            Ok("1") => 1,
            Ok("2") => 2,
            _ => 0,
        };
        if mode != 0 {
            tracing::info!(
                mode,
                "host lists are taken again by the size of what they recorded (VICTORY_LIST_BY_SIZE; 2: held apart from our lists, taken in the order they came back)"
            );
        }
        mode
    })
}

/// The class of a recording of `words` words, or of a host list that held
/// one at the most.
pub(crate) fn class(words: u32) -> u8 {
    let doublings = (words / BASE).checked_ilog2().map_or(0, |l| l + 1);
    doublings.min(CLASSES as u32 - 1) as u8
}

/// Which of the idle host lists, given by their classes in the order they
/// came back, a recording of class `want` takes: one of the smallest class
/// that suffices, and if none suffices one of the largest class there is
/// (it grows the least); among equals the last that came back.
pub(crate) fn pick(classes: &[u8], want: u8) -> Option<usize> {
    let mut best: Option<(usize, u8)> = None;
    for (i, &c) in classes.iter().enumerate() {
        let better = match best {
            None => true,
            Some((_, b)) if b >= want => c >= want && c <= b,
            Some((_, b)) => c >= b,
        };
        if better {
            best = Some((i, c));
        }
    }
    best.map(|(i, _)| i)
}

/// Since the last line of the log: recordings closed by class; host lists
/// that held a recording of a higher class than any before, and the classes
/// they went up by; recordings whose host list was of a lower class than
/// they are, and of a higher one.
static CLOSED: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static GREW: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static FIT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Host lists taken of a higher class than wanted, and of a lower one.
static TAKEN: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// A host list of class `got` is taken for a recording that wants `want`.
pub(crate) fn taken(want: u8, got: u8) {
    if got > want {
        TAKEN[0].fetch_add(1, Relaxed);
    } else if got < want {
        TAKEN[1].fetch_add(1, Relaxed);
    }
}

/// A recording of `words` words is translated to its end into a host list
/// that had held `before` words at the most.
pub(crate) fn closed(words: u32, before: u32) {
    let (is, was) = (class(words), class(before));
    CLOSED[is as usize].fetch_add(1, Relaxed);
    if is > was {
        GREW[0].fetch_add(1, Relaxed);
        GREW[1].fetch_add(u64::from(is - was), Relaxed);
        FIT[0].fetch_add(1, Relaxed);
    } else if is < was {
        FIT[1].fetch_add(1, Relaxed);
    }
}

/// For the frame-rate line: `idle` the classes of the idle host lists,
/// `backs` how many lists of ours wait for a recording, `cuts` the recordings
/// cut at a wait since the start (the host list of a part before the cut is
/// not told what it carried).
pub(crate) fn line(frames: f64, idle: &[u8], backs: usize, cuts: u64) {
    let per = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / frames;
    let closed: Vec<String> = CLOSED.iter().map(|c| format!("{:.1}", per(c))).collect();
    let mut by_class = [0usize; CLASSES];
    for &c in idle {
        by_class[(c as usize).min(CLASSES - 1)] += 1;
    }
    let grew = [GREW[0].swap(0, Relaxed), GREW[1].swap(0, Relaxed)];
    tracing::info!(
        "host lists by size (VICTORY_LIST_BY_SIZE={}): recordings per frame by class of {BASE} words doubling [{}]; host lists that grew a class since the last line: {} ({} classes); per frame {:.2} recordings larger than their host list had held and {:.1} smaller; host lists taken above the class wanted {:.2}, below {:.2}; idle host lists by class {:?}, {} lists of ours idle; {} recordings cut at a wait so far",
        mode(),
        closed.join(", "),
        grew[0],
        grew[1],
        per(&FIT[0]),
        per(&FIT[1]),
        per(&TAKEN[0]),
        per(&TAKEN[1]),
        by_class,
        backs,
        cuts
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_double_from_the_base() {
        assert_eq!(class(0), 0);
        assert_eq!(class(BASE - 1), 0);
        assert_eq!(class(BASE), 1);
        assert_eq!(class(2 * BASE - 1), 1);
        assert_eq!(class(2 * BASE), 2);
        assert_eq!(class(4 * BASE), 3);
        assert_eq!(class(8 * BASE), 4);
        assert_eq!(class(16 * BASE - 1), 4);
        assert_eq!(class(16 * BASE), 5);
        assert_eq!(class(u32::MAX), CLASSES as u8 - 1);
    }

    #[test]
    fn a_recording_takes_the_smallest_class_that_suffices() {
        // (In the order they came back; the last is the warmest.)
        let idle = [0, 3, 1, 0, 5, 1, 2];
        assert_eq!(pick(&idle, 0), Some(3));
        assert_eq!(pick(&idle, 1), Some(5));
        assert_eq!(pick(&idle, 2), Some(6));
        assert_eq!(pick(&idle, 3), Some(1));
        // None of class 4: the next above.
        assert_eq!(pick(&idle, 4), Some(4));
        assert_eq!(pick(&idle, 5), Some(4));
    }

    #[test]
    fn a_small_recording_leaves_the_large_host_lists() {
        let idle = [5, 4, 0, 5];
        assert_eq!(pick(&idle, 0), Some(2));
        // No small one left: the smallest there is.
        assert_eq!(pick(&[5, 4, 5], 0), Some(1));
    }

    #[test]
    fn without_one_that_suffices_the_largest_is_taken() {
        assert_eq!(pick(&[0, 2, 1, 2, 0], 4), Some(3));
        assert_eq!(pick(&[0, 0], 1), Some(1));
        assert_eq!(pick(&[], 1), None);
    }
}
