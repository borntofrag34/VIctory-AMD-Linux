//! Stretches of single programs' console code replaced before they are
//! decoded, keyed by the code's length and FNV-1a (the bytes as stored):
//! what no rule of the translation can give one program, and why in its
//! code. The title is never updated, so a program's code never changes and
//! a rule here is for good. Applied in
//! [`crate::native::NativeProgram::patched_code`], which every translation
//! path builds its program from; what follows treats the program like any
//! other. After gamingwithhomie/larp's `by_hash::CODE` (in their initial
//! import 85b5b41a9).

/// A stretch of one program's code replaced by other code.
pub struct Code {
    /// The key: the length in bytes and the FNV-1a (64-bit) of the
    /// program's code as stored.
    pub len: usize,
    pub fnv: u64,
    /// The bytes replaced, `from..to`, by `words`.
    pub from: usize,
    pub to: usize,
    pub words: &'static [u32],
    /// The switch that turns the rule off with `=0`.
    pub switch: &'static str,
}

/// The rules.
pub const CODE: &[Code] = &[
    // CalcChunkOffsets, the terrain tessellation's compute pass (the program
    // 792af18f4ca4c474): the mesh dispatch record it writes (issue #115).
    //
    // A console mesh dispatch has one dimension: its mesh programs read the
    // group's x alone, so a record means x groups whatever its second and
    // third dwords hold. On the host the same 12 bytes are the three counts
    // of `DispatchMesh`, which runs x * y * z groups. Every other writer of
    // mesh records stores (x, 1, 1), but this program stores v[4:7] = (the
    // groups of the three chunk sizes summed, 0, 0, 0) at 0x24c: the record
    // of the tessellated terrain's draws, x * 0 * 0 groups on the host, so
    // the sand of beaches and banks was not drawn over the depth the
    // pre-pass had written. `VICTORY_MESH_ONE_DIM` makes such a record
    // (x, 1, 1) in the argument clamp, which `VICTORY_UNCLAMPED=1` skips.
    //
    // The replacement stores (x, 1, 1, 0): the two moves of 0 into v5 and
    // v6 at 0x1c4 and 0x1c8 become moves of 1. Nothing reads v5 or v6
    // between them and the store at 0x24c (the stores at 0x230-0x240 take
    // v[14:17], v[0:3] and v[10:13]), and v7, the fourth dword, stays 0
    // (larp's reading of the code).
    Code {
        len: 768,
        fnv: 0x89a2_528d_b866_59d0,
        from: 0x1c4,
        to: 0x1cc,
        words: &[
            0x7E0A_0281, // 1c4 v_mov_b32 v5, 1
            0x7E0C_0281, // 1c8 v_mov_b32 v6, 1
        ],
        switch: "VICTORY_MESH_RECORD_AT_SOURCE",
    },
];

/// The FNV-1a (64-bit) of a program's code as stored: with its length, the
/// key of a [`Code`] rule.
pub fn code_key(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Whether a rule's switch is on (set and not `0`, or not set).
fn on(switch: &str) -> bool {
    #[cfg(test)]
    {
        let _ = switch;
        true
    }
    #[cfg(not(test))]
    {
        std::env::var_os(switch).is_none_or(|v| v != "0")
    }
}

/// `code` with what [`CODE`] replaces in that program.
pub fn replace_code(code: &mut [u8]) {
    let (len, mut fnv) = (code.len(), None);
    for rule in CODE.iter().filter(|r| r.len == len) {
        if *fnv.get_or_insert_with(|| code_key(code)) != rule.fnv || !on(rule.switch) {
            continue;
        }
        for (at, word) in (rule.from..rule.to).step_by(4).zip(rule.words) {
            code[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
}

/// Whether a rule (its switch on) replaces some of `code` (a program's code
/// as stored): what the game's log says of a program.
pub fn has_rule(code: &[u8]) -> bool {
    let mut fnv = None;
    CODE.iter()
        .filter(|r| r.len == code.len())
        .any(|r| *fnv.get_or_insert_with(|| code_key(code)) == r.fnv && on(r.switch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_fit_their_code() {
        for r in CODE {
            assert!(r.from < r.to && r.to <= r.len && r.from % 4 == 0 && r.to % 4 == 0);
            assert_eq!(r.words.len() * 4, r.to - r.from);
        }
    }

    #[test]
    fn a_code_of_another_key_is_untouched() {
        let mut code = vec![0x11u8; 768];
        let before = code.clone();
        replace_code(&mut code);
        assert_eq!(code, before);
        assert!(!has_rule(&code));
    }

    #[test]
    fn fnv_of_nothing_is_the_offset_basis() {
        assert_eq!(code_key(&[]), 0xcbf2_9ce4_8422_2325);
        assert_eq!(code_key(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
