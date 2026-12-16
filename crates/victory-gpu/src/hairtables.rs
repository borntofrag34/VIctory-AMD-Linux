//! The two tables of the hair's colours, read when their copy is recorded
//! (`VICTORY_HAIR_TABLES`, on; `=0`: read at the list's submission, as
//! before). Issue #66, after iceboerg00/larp-amd PR #1322 (a847980d7,
//! 1b679c163, 0785aff8d), itself after larpcity/larp #3450.
//!
//! The title keeps the colours of the hair on screen in two small textures,
//! a row for each, and copies both whole from a buffer every frame. A hair's
//! entry names its rows, and the rows move as characters come and go. A copy
//! out of title memory into a texture is filled at the list's submission
//! (`crate::list` `copy_texture_region`, `HostList::defer_fill_buffer`), by
//! which time the title can have the next frame's rows there: a hair whose
//! entry still named its old row then took another's colour for a frame
//! (hair, wigs and beards, most at a 30 fps cap).
//!
//! The hair resolve's own descriptor table (`CS_ResolveToGBufferTiled_0` to
//! `_7`, root slot 0, at [`VIEWS_AT`]) names the two textures ([`note`], at
//! its dispatches in `crate::draw`); a copy into either is read when it is
//! recorded ([`is_table`], `HostList::fill_now`). With written-down lists
//! (`VICTORY_THIN=1`) that is when our thread translates the call: still
//! ahead of the submission.
//!
//! Larp forgets a released texture from its slot at the resource's drop. Here
//! each slot keeps, beside the title's object, the serial of its host copy
//! (`crate::resource::HostTexture::serial`): a texture made later at the
//! same address has another host copy, and is copied as any other.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use crate::descriptor::View;

/// `VICTORY_HAIR_TABLES`: on unless `0` (A/B-able in diagnostics builds).
#[cfg(windows)]
pub(crate) fn on() -> bool {
    crate::toggled!("VICTORY_HAIR_TABLES")
}

/// The hair resolve's programs (`CS_ResolveToGBufferTiled_0` to `_7`), by
/// the hash the logs give them.
const RESOLVE: [&str; 8] = [
    "1c8165626a581de4",
    "0ccc14877cbec21e",
    "a83a0864ccef9b67",
    "738350c1a01b713a",
    "d240837d597ce9d1",
    "f7fecc64e2b98ed5",
    "0c0380d9ec648626",
    "54bcc8478432ba15",
];

/// Where the resolve's first table (root slot 0) holds their views, in bytes.
pub(crate) const VIEWS_AT: [u64; 2] = [31 * 32, 32 * 32];

/// The two textures as the last resolve named them: the title's object (0:
/// none yet) and the serial of its host copy then (0: none made yet).
struct Tables {
    objects: [AtomicUsize; 2],
    serials: [AtomicU64; 2],
}

#[cfg(windows)]
static TABLES: Tables = Tables::new();

impl Tables {
    const fn new() -> Tables {
        Tables {
            objects: [const { AtomicUsize::new(0) }; 2],
            serials: [const { AtomicU64::new(0) }; 2],
        }
    }

    /// A resolve names `views`, each with its host copy's serial.
    fn note(&self, views: [Option<(View, u64)>; 2]) {
        for (i, view) in views.into_iter().enumerate() {
            if let Some((View::Shader(object, _), serial)) = view {
                self.serials[i].store(serial, Relaxed);
                self.objects[i].store(object, Relaxed);
            }
        }
    }

    /// Whether `object` is one of the two, its host copy's serial asked
    /// (`serial`) only when the object is.
    fn holds(&self, object: usize, serial: impl FnOnce() -> Option<u64>) -> bool {
        if object == 0 {
            return false;
        }
        let Some(i) = self.objects.iter().position(|o| o.load(Relaxed) == object) else {
            return false;
        };
        let want = self.serials[i].load(Relaxed);
        want != 0 && serial() == Some(want)
    }
}

/// Whether the program `hash` is one of the hair resolve's.
pub(crate) fn resolves(hash: &str) -> bool {
    RESOLVE.contains(&hash)
}

/// The hair resolve runs with these views at [`VIEWS_AT`].
#[cfg(windows)]
pub(crate) fn note(views: [Option<View>; 2]) {
    if !on() {
        return;
    }
    let n = COUNTS[NOTED].fetch_add(1, Relaxed) + 1;
    let views = views.map(|v| {
        v.map(|v| {
            let serial = match v {
                View::Shader(object, _) => serial_of(object).unwrap_or(0),
                _ => 0,
            };
            (v, serial)
        })
    });
    if n == 1 {
        tracing::info!(views = ?views, "hair colour tables (VICTORY_HAIR_TABLES): the first hair resolve names them; copies into them are read when recorded");
    }
    TABLES.note(views);
}

/// Whether the title's texture `object` is one of the two tables.
#[cfg(windows)]
pub(crate) fn is_table(object: usize) -> bool {
    // (Off, even with tables noted before: `VICTORY_AB` turns it off in
    // its phases.)
    TABLES.holds(object, || serial_of(object)) && on()
}

#[cfg(windows)]
fn serial_of(object: usize) -> Option<u64> {
    crate::resource::host_copy(object as crate::object::This).map(|h| h.serial)
}

/// Counted: the hair resolves that named the tables, the copies into them
/// read when recorded, those left to the submission because the list writes
/// their source before them.
#[cfg(windows)]
const NOTED: usize = 0;
#[cfg(windows)]
pub(crate) const READ_NOW: usize = 1;
#[cfg(windows)]
pub(crate) const LEFT: usize = 2;
#[cfg(windows)]
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Counts a copy into a table (`READ_NOW` or `LEFT`), with a line at each
/// power of two.
#[cfg(windows)]
pub(crate) fn count(what: usize) {
    let n = COUNTS[what].fetch_add(1, Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::info!(
            read_when_recorded = COUNTS[READ_NOW].load(Relaxed),
            left_to_submission = COUNTS[LEFT].load(Relaxed),
            resolves = COUNTS[NOTED].load(Relaxed),
            "hair colour tables (VICTORY_HAIR_TABLES): copies into them read when recorded, and left to the submission because their list writes the source first"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: usize = 0x10;
    const B: usize = 0x20;
    const C: usize = 0x30;

    fn shader(object: usize, serial: u64) -> Option<(View, u64)> {
        Some((View::Shader(object, None), serial))
    }

    #[test]
    fn only_the_textures_the_last_resolve_named_are_tables() {
        let tables = Tables::new();
        // Before the first resolve none is, the null object neither.
        assert!(!tables.holds(0, || Some(1)) && !tables.holds(A, || Some(1)));
        tables.note([shader(A, 1), shader(B, 2)]);
        assert!(tables.holds(A, || Some(1)) && tables.holds(B, || Some(2)));
        assert!(!tables.holds(C, || Some(1)));
        // A view that is missing or of another kind leaves the one known.
        tables.note([None, Some((View::Constant(C as u64, 256), 3))]);
        assert!(tables.holds(A, || Some(1)) && tables.holds(B, || Some(2)));
        assert!(!tables.holds(C, || Some(3)));
        // Made again by the title: the new one, and no longer the old.
        tables.note([shader(C, 4), None]);
        assert!(tables.holds(C, || Some(4)) && !tables.holds(A, || Some(1)));
    }

    #[test]
    fn a_texture_made_later_at_a_tables_address_is_none() {
        let tables = Tables::new();
        tables.note([shader(A, 1), shader(B, 2)]);
        // A released, another made at its address: another host copy.
        assert!(!tables.holds(A, || Some(7)));
        // Or none yet.
        assert!(!tables.holds(A, || None));
        assert!(tables.holds(B, || Some(2)));
        // Named by a resolve before its host copy was made: no table until
        // a resolve names it with one.
        tables.note([shader(C, 0), None]);
        assert!(!tables.holds(C, || Some(0)) && !tables.holds(C, || None));
        tables.note([shader(C, 9), None]);
        assert!(tables.holds(C, || Some(9)));
    }

    #[test]
    fn the_serial_is_asked_only_for_a_table() {
        let tables = Tables::new();
        tables.note([shader(A, 1), None]);
        assert!(!tables.holds(B, || panic!("asked for an object that is no table")));
        assert!(!tables.holds(0, || panic!("asked for the null object")));
    }

    #[test]
    fn the_resolve_is_told_by_its_whole_hash() {
        assert!(resolves("1c8165626a581de4") && resolves("54bcc8478432ba15"));
        assert!(!resolves("1c81") && !resolves(""));
    }
}
