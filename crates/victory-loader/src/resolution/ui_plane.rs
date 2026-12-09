//! Let the title lay out the interface at its design resolution and use its
//! second present plane for the result. The compositor downsamples that plane
//! onto the scene, at 1280x720, at 1920x1080 and at 2560x1440. This also
//! covers fixed-pixel panels and opening credits. (At 3840x2160 the scene's
//! plane is the interface's size already: nothing to do.)

use super::{HEIGHT_CHANGED, OUTPUT, SCREEN_HEIGHT, SET_SCREEN_SIZE, Site, rel};
use std::ffi::OsStr;

/// How many times a scene of `output` goes into the interface's 3840x2160,
/// each way, in halves (6: three times, 4: twice, 3: one and a half): the
/// outputs that get a plane of their own for it. At any other size the
/// interface stays in the scene's plane, with its elements as many pixels
/// large as at 3840x2160 (twice too large at 1920x1080: a tip's panel ran off
/// the bottom of the picture; one and a half at 2560x1440).
pub(super) fn halves(output: (u32, u32)) -> Option<u32> {
    match output {
        (1280, 720) => Some(6),
        (1920, 1080) => Some(4),
        (2560, 1440) => Some(3),
        _ => None,
    }
}

pub(super) fn requested(
    output: (u32, u32),
    setting: Option<&OsStr>,
    planes: Option<&OsStr>,
) -> bool {
    halves(output).is_some() && setting == Some(OsStr::new("1")) && planes != Some(OsStr::new("0"))
}

// The display initializer chooses a 64 MiB pool for the single plane and
// an 82 MiB pool for the split display. Use the latter to fit both pairs
// of buffers, including the interface at 3840×2160.
// A 2560x1440 scene's pair with the interface's is 91.4 MiB (two buffers a
// plane, four bytes a pixel: the single plane's 64 MiB is two of 3840x2160
// but for 0.7 MiB), more than the title has a pool for: 96 MiB there.
const SINGLE_POOL: [u8; 4] = (64u32 << 20).to_le_bytes();
const SPLIT_POOL: u32 = 82 << 20;
const SPLIT_POOL_1440: u32 = 96 << 20;

/// Both planes' buffers for a scene of `output` under the 3840x2160 interface.
fn buffers(output: (u32, u32)) -> u32 {
    2 * 4 * (output.0 * output.1 + 3840 * 2160)
}

/// The display pool's size for a scene of `output` and the interface's plane:
/// the title's own for two planes where that holds them.
pub(super) fn pool(output: (u32, u32)) -> [u8; 4] {
    if buffers(output) <= SPLIT_POOL { SPLIT_POOL } else { SPLIT_POOL_1440 }.to_le_bytes()
}
pub(super) const POOL: Site = Site {
    at: 0x247ad4b,
    what: "separate interface plane display pool",
    bytes: &SINGLE_POOL,
};

/// What goes at [`OUTPUT`] for a scene of `output` ([`halves`] knows it) under
/// an interface of 3840x2160.
pub(super) fn output_code(output: (u32, u32)) -> Vec<u8> {
    if halves(output) == Some(3) {
        return output_code_halved(output);
    }
    // At this point RSI holds the video settings. Width and height are
    // consecutive u32 fields in both resolutionFullscreen and uiResolution.
    let mut prefix = vec![0x48, 0x8d, 0x8e]; // lea rcx, [rsi + uiOverlay]
    prefix.extend(0x1e8u32.to_le_bytes());
    prefix.extend([0x48, 0xb8]); // mov rax, packed output size
    prefix.extend(output.0.to_le_bytes());
    prefix.extend(output.1.to_le_bytes());
    prefix.extend([0x48, 0x89, 0x41, 0x1c]); // resolutionFullscreen = rax
    // lea rdx, [rax + 2*rax] or [rax + rax]: both halves times 3 or 2, 3840x2160.
    prefix.extend([
        0x48,
        0x8d,
        0x14,
        if halves(output) == Some(4) { 0x00 } else { 0x40 },
    ]);
    prefix.extend([0x48, 0x89, 0x51, 0x04]); // uiResolution = rdx
    prefix.extend([0xc6, 0x01, 0x01]); // uiOverlay = true
    prefix.extend([0x8b, 0x79, 0x20]); // edi = output height; eax still holds width
    // The rest of the original block sets the screen size and only notifies
    // the renderer if the height changed. Its branches stay at the same addresses.
    let mut code = OUTPUT.bytes.to_vec();
    code[..prefix.len()].copy_from_slice(&prefix);
    code
}

/// [`output_code`] where the interface is one and a half times the scene:
/// the halving is three bytes more than the block has after the lines above,
/// so the whole block is written anew, as [`super::output_code`] does. The
/// settings' address stays in RDI over the calls (the title's block uses EDI
/// and EBP so itself), and the size setter is handed the packed size in RCX:
/// it stores ECX and EDX and returns.
fn output_code_halved(output: (u32, u32)) -> Vec<u8> {
    let at = OUTPUT.at;
    let end = OUTPUT.bytes.len();
    let mut c = vec![0x48, 0x8d, 0xbe]; // lea rdi, [rsi + uiOverlay]
    c.extend(0x1e8u32.to_le_bytes());
    c.extend([0x48, 0xb9]); // mov rcx, packed output size
    c.extend(output.0.to_le_bytes());
    c.extend(output.1.to_le_bytes());
    c.extend([0x48, 0x89, 0x4f, 0x1c]); // resolutionFullscreen = rcx
    c.extend([0x48, 0x8d, 0x14, 0x49]); // lea rdx, [rcx + 2*rcx]: both halves times 3
    c.extend([0x48, 0xd1, 0xea]); // shr rdx, 1: both even, so 3840x2160
    c.extend([0x48, 0x89, 0x57, 0x04]); // uiResolution = rdx
    c.extend([0xc6, 0x07, 0x01]); // uiOverlay = true
    c.extend([0x8b, 0x2d]); // mov ebp, [screen height]
    c.extend(rel(SCREEN_HEIGHT, at + c.len() + 4));
    c.extend([0x8b, 0x57, 0x20]); // mov edx, output height; ecx is the width
    c.push(0xe8); // call the setter
    c.extend(rel(SET_SCREEN_SIZE, at + c.len() + 4));
    c.extend([0x3b, 0x6f, 0x20]); // cmp ebp, output height
    c.extend([0x74, (end - (c.len() + 2)) as u8]); // je end
    c.extend([0xb1, 0x01, 0xe8]); // mov cl, 1 ; call
    c.extend(rel(HEIGHT_CHANGED, at + c.len() + 4));
    assert_eq!(c.len(), end);
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_an_output_the_interface_is_a_multiple_of_and_an_enabled_compositor() {
        let on = Some(OsStr::new("1"));
        let off = Some(OsStr::new("0"));
        assert!(requested((1280, 720), on, None));
        assert!(requested((1280, 720), on, on));
        assert!(!requested((1280, 720), on, off));
        assert!(!requested((1280, 720), None, on));
        assert!(requested((1920, 1080), on, None));
        assert!(!requested((1920, 1080), on, off));
        assert!(!requested((1664, 936), on, on));
        assert!(requested((2560, 1440), on, None));
        assert!(!requested((2560, 1440), on, off));
        assert!(!requested((3840, 2160), on, on));
    }

    #[test]
    fn keeps_the_title_size_setter_and_separates_scene_and_interface() {
        let unpack = |s: u64| (s as u32, (s >> 32) as u32);
        for output in [(1280, 720), (1920, 1080)] {
            let code = output_code(output);
            let size = u64::from_le_bytes(code[9..17].try_into().unwrap());
            assert_eq!(unpack(size), output);
            // What the instruction after it makes of the size: base and index are both RAX.
            assert_eq!(code[21..24], [0x48, 0x8d, 0x14]);
            let scaled = size + (size << (code[24] >> 6));
            assert_eq!(code[24] & 0x3f, 0, "{output:?}");
            assert_eq!(unpack(scaled), (3840, 2160), "{output:?}");
            assert_eq!(code.len(), OUTPUT.bytes.len());
            assert_eq!(code[35..], OUTPUT.bytes[35..]);
        }
        assert_eq!(SPLIT_POOL - u32::from_le_bytes(SINGLE_POOL), 18 << 20);
    }

    #[test]
    fn halves_the_tripled_size_at_1440_and_ends_where_the_block_ends() {
        let output = (2560, 1440);
        let code = output_code(output);
        assert_eq!(code.len(), OUTPUT.bytes.len());
        assert_eq!(code[..9], [0x48, 0x8d, 0xbe, 0xe8, 0x01, 0, 0, 0x48, 0xb9]);
        let size = u64::from_le_bytes(code[9..17].try_into().unwrap());
        assert_eq!((size as u32, (size >> 32) as u32), output);
        // lea rdx, [rcx + 2*rcx] ; shr rdx, 1
        assert_eq!(code[21..28], [0x48, 0x8d, 0x14, 0x49, 0x48, 0xd1, 0xea]);
        let scaled = (size * 3) >> 1;
        assert_eq!((scaled as u32, (scaled >> 32) as u32), (3840, 2160));
        // The three places it goes to are the title's block's own.
        let to = |operand: usize| {
            let d = i32::from_le_bytes(code[operand..operand + 4].try_into().unwrap());
            (OUTPUT.at + operand + 4).wrapping_add_signed(d as isize)
        };
        assert_eq!(code[35..37], [0x8b, 0x2d]);
        assert_eq!(to(37), SCREEN_HEIGHT);
        assert_eq!(code[44], 0xe8);
        assert_eq!(to(45), SET_SCREEN_SIZE);
        assert_eq!(code[52..54], [0x74, 7]);
        assert_eq!(code[56], 0xe8);
        assert_eq!(to(57), HEIGHT_CHANGED);
        // As the title's own block's operands say.
        let own = |operand: usize| {
            let d = i32::from_le_bytes(OUTPUT.bytes[operand..operand + 4].try_into().unwrap());
            (OUTPUT.at + operand + 4).wrapping_add_signed(d as isize)
        };
        assert_eq!(own(37), SCREEN_HEIGHT);
        assert_eq!(own(46), SET_SCREEN_SIZE);
        assert_eq!(own(57), HEIGHT_CHANGED);
    }

    #[test]
    fn the_pool_holds_both_planes() {
        for output in [(1280, 720), (1920, 1080), (2560, 1440)] {
            let pool = u32::from_le_bytes(pool(output));
            assert!(pool >= buffers(output) + (2 << 20), "{output:?}");
        }
        assert_eq!(pool((1280, 720)), SPLIT_POOL.to_le_bytes());
        assert_eq!(pool((1920, 1080)), SPLIT_POOL.to_le_bytes());
        assert_eq!(pool((2560, 1440)), (96u32 << 20).to_le_bytes());
    }
}
