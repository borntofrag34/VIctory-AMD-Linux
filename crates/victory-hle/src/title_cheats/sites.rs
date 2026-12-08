//! Where the game's functions and globals the cheats use are, and the bytes
//! of each function compared at load (game_scarlett_master.exe 1.0.2.1,
//! image offsets). A cheat whose functions differ is not offered (said in
//! the log once, its key does nothing but say so).
//!
//! Offsets, names and bytes from ReTerryDavis/ReVIctory
//! `crates/victory-hle/src/title_cheats.rs` (main, GPL-3.0-or-later); every
//! one of the 47 compared here was checked against our copy of the image
//! (2026-12-08, all equal to the file's bytes). The free camera's and the
//! field of view's (ReVIctory ca1a3a6, 0b64e1e, 985d218): their 5 of
//! ReVIctory's, and 6 more of ours that tie the globals and data offsets
//! they write to the code that uses them (the same day, all equal).
//! The weather's set-and-lock and clear functions replace the old next-weather step.

use super::Cheat;

/// `[+0xab56e38]`: the player's ped.
pub(super) const PLAYER_PED: usize = 0xab5_6e38;
/// `[+0xab760c8]`: the player's (current) vehicle.
pub(super) const PLAYER_VEHICLE: usize = 0xab7_60c8;
/// The id of an entity, in it.
pub(super) const ENTITY_ID: usize = 0x9c;
/// An entity's fixed/frozen flag byte (bit 0: frozen). The game's own
/// freeze of a group of entities (`+0x7ecdc0`) sets and clears that bit
/// along with its physics; about 25 places test it and skip their work.
pub(super) const ENTITY_FROZEN_BYTE: usize = 0xe8;
const ENTITY_FREEZE_GROUP: usize = 0x7e_cdc0;
/// The task queue the game's own cheats go to.
pub(super) const PHASE: i32 = 4;

/// `+0x2e5b80(phase, closure)`: runs the closure on the game's task queue
/// `phase` (at once when the thread has no queues, or is in that phase).
pub(super) const RUN_IN_PHASE: usize = 0x2e_5b80;
/// `+0xab56e40[phase]`: the phase whose queue stands in for an empty one.
pub(super) const PHASE_FALLBACK: usize = 0xab5_6e40;
/// The closure's copy for a 4-byte capture, and a function that does nothing.
pub(super) const COPY_U32: usize = 0x13b_41f0;
pub(super) const NOTHING: usize = 0x4380;

// Health and invincibility.
pub(super) const HEAL_GUARD: usize = 0x4e3_fa30;
pub(super) const REFILL_HEALTH: usize = 0x2b8_3c90;
pub(super) const HEALTH_OF: usize = 0x1a5_96c0;
pub(super) const ENTITY_ENABLE_INVINCIBILITY: usize = 0x4be_c890;
pub(super) const ENTITY_DISABLE_INVINCIBILITY: usize = 0x4be_d150;
/// Threshold 1, cannot be damaged, the core layer off.
pub(super) const ENTITY_SET_FULL_INVINCIBLE: usize = 0x4bb_c750;
/// Ors a damage-proof mask into the entity's damage controller.
pub(super) const ENTITY_APPLY_DAMAGE_PROOF_MASK: usize = 0x151_a850;
pub(super) const ECS_GET_DAMAGEABLE_COMPONENT: usize = 0x504_9640;
/// `(ecs manager, vehicle)`: attaches the damageable component (0x15).
pub(super) const ENTITY_ENSURE_DAMAGEABLE_COMPONENT: usize = 0x1a6_1c00;
/// `[+0xab56e30]`: the ECS component manager.
pub(super) const ECS_COMPONENT_MANAGER: usize = 0xab5_6e30;
const VEH_SET_DAMAGE_FLAG_BIT1: usize = 0x2b7_9e80;
/// Attaches (or finds) the proofs component (0x17).
pub(super) const ENTITY_ENSURE_PROOFS_COMPONENT: usize = 0x157_b710;
pub(super) const ENTITY_GET_PROOFS_COMPONENT: usize = 0x03d_db40;
/// Invincible, collision, weapons, fire, explosion, melee, steam, drown,
/// ballistic and deformation proofs (bits of the proofs component's +0x10).
pub(super) const ENTITY_PROOFS_VEHICLE_GODMODE: u32 = 0x2f5f;
/// Bullet, fire, explosion, collision and fall, melee, drown proofs.
pub(super) const ALL_DAMAGE_PROOFS: u32 = 0x001e_0810;

// Wanted level.
pub(super) const SET_WANTED: usize = 0x236_7480;
const WANTED_UP: usize = 0x236_7300;
pub(super) const WANTED_OF: usize = 0x4f6_8b80;
pub(super) const WANTED_LEVEL: usize = 0x5f2c;
pub(super) const WANTED_SET_MAX_LEVEL: usize = 0x582_f080;
/// `[+0xa0206cc]`: the most stars the game gives now.
pub(super) const WANTED_MAX_LEVEL: usize = 0xa02_06cc;

// Vehicle repair.
pub(super) const REPAIR_VEHICLE: usize = 0x1d1_b1c0;
pub(super) const VEHICLE_PARTS: usize = 0x505_72a0;
pub(super) const REPAIR_PART: usize = 0x3d2_e580;

// Weather and clock.
/// `(index, flags)`: weather type `index` at once (from and to, and the
/// forced type); flags bit 0 locks it, which the game's weather update and
/// its calendar then leave alone. Does nothing for an index past the count.
pub(super) const WEATHER_SET_IMMEDIATE: usize = 0x237_1e60;
/// The forced type off (-1), the pause byte cleared.
pub(super) const WEATHER_CLEAR_FORCED: usize = 0x237_0e70;
/// The override off: from and to back to the calendar's (a no-op while no
/// override is set).
pub(super) const WEATHER_CLEAR_OVERRIDE: usize = 0x237_2030;
/// `(hash) -> index`: finds a weather type in the table (compared for the
/// two globals it reads: the count and the table).
const WEATHER_FIND_BY_HASH: usize = 0x1cd_5210;
/// `[+0xab45e80]`: how many weather types; `[+0xab45eb8]`: their table
/// (0x38 bytes each, the name's hash first).
pub(super) const WEATHER_COUNT: usize = 0xab4_5e80;
pub(super) const WEATHER_TABLE: usize = 0xab4_5eb8;
/// `[+0xab46190]`, `[+0xab46194]`: the weather types blended from and to.
pub(super) const WEATHER_FROM: usize = 0xab4_6190;
pub(super) const WEATHER_TO: usize = 0xab4_6194;
/// `[+0xab461ac]`: the lock byte (flags bit 0 of the immediate set);
/// `[+0xab461c8]`: the hold's end, which the immediate set zeroes.
pub(super) const WEATHER_LOCKED: usize = 0xab4_61ac;
pub(super) const WEATHER_HOLD_UNTIL_EPOCH: usize = 0xab4_61c8;
/// `(hour, minute, second)`: the game's clock skip (moves the date on a day
/// when the hour has passed); `+0x1ab9b20` sets the clock exactly.
pub(super) const ADVANCE_CLOCK: usize = 0x301_39e0;
pub(super) const SET_CLOCK_EXACT: usize = 0x1ab_9b20;
const CLOCK_UPDATE: usize = 0x151_20b0;
/// `[+0xab5cdd0]`: hour, minute, second (u32 each).
pub(super) const CLOCK_TIME: usize = 0xab5_cdd0;
/// `[+0x7f028ea]`: the clock's pause byte, which the clock update reads.
pub(super) const CLOCK_PAUSED: usize = 0x7f0_28ea;

// Waypoint and moves.
pub(super) const GET_GROUND_Z: usize = 0x0fd_ba70;
pub(super) const ENTITY_SET_WORLD_POS: usize = 0x52a_e150;
pub(super) const VEH_SET_WORLD_POS: usize = 0x1a5_7430;
pub(super) const GPS_WAYPOINT_GET: usize = 0x0d8_a760;
pub(super) const GPS_WAYPOINT_ACTIVE: usize = 0x0d8_a770;
const GPS_WAYPOINT_SET: usize = 0x22e_0350;

// Ammunition.
pub(super) const PED_GET_EQUIPPED_WEAPON: usize = 0x0b1_9180;
pub(super) const VEH_GET_WEAPON: usize = 0x0b1_9100;
pub(super) const WEAPON_SET_AMMO_IN_CLIP: usize = 0x0df_a360;
/// The player's weapon manager (+0x44e infinite clip, +0x44c/+0x44d the
/// inventory's encoded infinite ammo).
pub(super) const PED_WEAPON_MGR: usize = 0x50a_b0d0;
const PED_HAS_INF_CLIP: usize = 0x12e_22f0;
const INV_HAS_INF_AMMO: usize = 0x14f_2070;

// Free camera and field of view.
/// `+0x4a247e0(frame, camera manager, viewport)`: builds the render viewport
/// from the camera frame (`victory_loader::camera_hook` calls ours first).
const CAMERA_VIEWPORT_UPDATE: usize = 0x4a2_47e0;
/// `+0x4a248b0(frame)`, which it calls: reads the frame's position row,
/// its sector from the two 16-bit halves of the fourth float, 32 m each.
const CAMERA_FRAME_POSITION: usize = 0x4a2_48c0;
/// `[+0xa02cf40]`: the active camera, as the frame (right, forward, up
/// rows, the position with its 32 m sector packed in the fourth float, the
/// vertical field of view at +0x50). `+0xa81940` copies it into the frame
/// every frame (`+0x53af8b0`), then calls the function above.
pub(super) const ACTIVE_CAMERA: usize = 0xa02_cf40;
const CAMERA_FRAME_FROM_ACTIVE: usize = 0xa8_1b08;
/// `+0x53af8b0` takes the field of view (1 to 130 degrees) at +0x50.
const CAMERA_FRAME_FOV_COPY: usize = 0x53a_faa0;
/// `[+0x98c1460]`, `[+0x9e58200]`: the camera's move over the last frame
/// and its speed, as `+0xf51cb0` works them out.
pub(super) const ACTIVE_CAMERA_MOVE: usize = 0x98c_1460;
pub(super) const ACTIVE_CAMERA_SPEED: usize = 0x9e5_8200;
const CAMERA_MOTION: usize = 0xf5_1ffe;
/// In a camera frame: the position row and the vertical field of view.
pub(super) const FRAME_POSITION: usize = 0x30;
pub(super) const FRAME_FOV: usize = 0x50;
/// In the viewport, bit 3: the previous frame's camera values are there to
/// blend with (tested by the viewport's update at `+0x875346`).
pub(super) const VIEWPORT_FLAGS: usize = 0x8a0;
const VIEWPORT_PREVIOUS: usize = 0x87_5346;
/// Streaming and detail focus (`CFocusEntityMgr`): a position and speed in
/// place of the player's (`+0xab56f20` = 2), and the same at a priority
/// (`+0xab56f70`, read by `+0xa81940`); cleared back to the player's.
pub(super) const FOCUS_SET_POS_AND_VEL: usize = 0x275_ff60;
pub(super) const FOCUS_SET_POP_OVERRIDE: usize = 0x275_ff90;
pub(super) const FOCUS_CLEAR_POP_OVERRIDE: usize = 0x275_ffc0;
pub(super) const FOCUS_CLEAR_DEFAULT: usize = 0x588_5500;
/// The priority the game's own scene streamers take; it clears it as the
/// free camera does (`+0x2650a5e`: the default focus, then priority 3).
pub(super) const FOCUS_PRIORITY: i32 = 3;

/// Code of the game's, compared at load: what, where, the bytes (hex).
struct Check {
    what: &'static str,
    at: usize,
    hex: &'static str,
}

#[rustfmt::skip]
const CHECKS: [Check; 58] = [
    Check { what: "task queue", at: RUN_IN_PHASE, hex: "41565657534883ec484889d78b059a2fb20665488b14255800000089ce488b04c280b808000000007505e8e55d2f0565488b042558000000488b08488b810014" },
    Check { what: "closure copy", at: COPY_U32, hex: "4885c974048b028901c3" },
    Check { what: "empty function", at: NOTHING, hex: "c3" },
    Check { what: "player ped", at: 0x301_19a0, hex: "4883ec28488b058d54b4074885c074264883782000741f8b05cf1d93073b05150fef047411e8060b32008b05bc1d93078905020fef044883c428c3" },
    Check { what: "heal cheat", at: 0x301_19e0, hex: "5657534883ec20488b354a54b4074885f6740f8b8e9c000000e832e0e20184c074084883c4205b5f5ec3" },
    Check { what: "heal guard", at: HEAL_GUARD, hex: "564883ec20e84681f7ff4885c0750e4885c00f95c020c84883c4205ec3488b48204889c6e80700000089c14889f0ebdf" },
    Check { what: "health refill", at: REFILL_HEALTH, hex: "4883ec2831d2e8255aedfe4885c0740c4889c14883c428e9046bcefe904883c428c3" },
    Check { what: "health component", at: HEALTH_OF, hex: "56534883ec284889ce8b899c00000089d380f301e867ff5e034885c00f95c108d974184885c0740f488b4020488b40684883c4285b5ec331c0ebf5488b0d2ed70f094889f2e8f6840000ebd7" },
    Check { what: "health values", at: 0x186_a7b0, hex: "41565657534883ec48c5f8297c2430c5f829742420c5fa107138c5fa1079404889cee8a91c07ff48" },
    Check { what: "entity enable invincibility", at: ENTITY_ENABLE_INVINCIBILITY, hex: "564883ec504885c9746d4889ce8b899c000000e898cd45004885c07413804817" },
    Check { what: "entity disable invincibility", at: ENTITY_DISABLE_INVINCIBILITY, hex: "564883ec504885c9746d4889ce8b899c000000e8d8c445004885c07413806017" },
    Check { what: "entity set full invincible", at: ENTITY_SET_FULL_INVINCIBLE, hex: "5657534883ec204489c34889d74889ce4584c0742cba01000000e80109000048" },
    Check { what: "entity apply damage proof mask", at: ENTITY_APPLY_DAMAGE_PROOF_MASK, hex: "5657534883ec504889cf8b899c00000089d6e8d9edb2034885c0752c4889f9e8" },
    Check { what: "ecs damageable component", at: ECS_GET_DAMAGEABLE_COMPONENT, hex: "b811050000488d15645db705c4e278f7c14c69c038020000418b44101485c074" },
    Check { what: "entity ensure proofs component", at: ENTITY_ENSURE_PROOFS_COMPONENT, hex: "56448b819c000000b8110500004889ca" },
    Check { what: "entity get proofs component", at: ENTITY_GET_PROOFS_COMPONENT, hex: "b811050000488d1564187e0ac4e278f7" },
    Check { what: "entity ensure damageable component", at: ENTITY_ENSURE_DAMAGEABLE_COMPONENT, hex: "56574883ec484889cf8b8a9c0000004889d6e8297a5e034885c074074883c448" },
    Check { what: "vehicle ecs component manager", at: VEH_SET_DAMAGE_FLAG_BIT1 + 0x82, hex: "488b0d27cffd07b0014889f2" },
    Check { what: "vehicle damage flags", at: VEH_SET_DAMAGE_FLAG_BIT1 + 0x5c, hex: "8a88b002000080f30100db80e1fd08d98888b00200004883" },
    Check { what: "vehicle repair cheat", at: 0x301_1a91, hex: "488b3d3046b6074885ff74444889f9e81b97d0fe8b8f9c000000e8f05704024885c0742c8b88c40000004885c97421488bb8c800000048c1e102488d1c894889f9e8a9cad1004883c7144883c3ec75ee" },
    Check { what: "vehicle repair", at: REPAIR_VEHICLE, hex: "564883ec204889ce8b899c000000e86de432034885c074084889c1e8e0911d044889f14883c4205ee973a7e403" },
    Check { what: "vehicle parts", at: VEHICLE_PARTS, hex: "89c82500003e003d00000400753a81e1ffff01000faf0d296db605488b052e6db60583c1120fb70448483dffff00007417488b0d286db605480faf812801000048038120010000c331c0c3" },
    Check { what: "part repair", at: REPAIR_PART, hex: "c5fa1009e9f7c331fc" },
    Check { what: "equipped weapon", at: PED_GET_EQUIPPED_WEAPON, hex: "56574883ec288bb19c0000004889cf89f1e88a835c044885c07422488b8088000000488d1557d7090a4885c0480f45d0" },
    Check { what: "vehicle weapon", at: VEH_GET_WEAPON, hex: "56574883ec2831c04885d2740a48833db3cf050a0075074883c4285f5ec34c89ce4c89c7e8a71042044885c07417488b" },
    Check { what: "set ammo in clip", at: WEAPON_SET_AMMO_IN_CLIP, hex: "41574156565755534883ec28f681cb110000020f84a50000000fb78130030000448b8938030000448bb1a01100004889" },
    Check { what: "ped weapon manager", at: PED_WEAPON_MGR, hex: "4883ec28e8170000004885c07409488b40184883c428c331" },
    Check { what: "ped infinite clip flag", at: PED_HAS_INF_CLIP, hex: "4883ec284885c9742580793003751f8b899c000000e8c68ddc034885c0740f8a884e0400" },
    Check { what: "inventory infinite ammo flag", at: INV_HAS_INF_AMMO, hex: "534883ec204889c88a89bd0200008a98bc020000d0c130cb80e103c0c30480c1" },
    Check { what: "set wanted level", at: SET_WANTED, hex: "4157415641554154565755534881ecd80100004889ce85d20f84f90000004885f60f84700200008b9e9c000000408aac" },
    Check { what: "wanted component", at: WANTED_OF, hex: "89c82500003e003d00000600753a81e1ffff01000faf0d3163c505488b053663c50583c14a0fb70448483dffff00007417488b0d3063c505480faf81a8040000480381a0040000c331c0c3" },
    Check { what: "raise wanted level", at: WANTED_UP, hex: "4157415641554154565755534883ec584885c90f84540100004889cf8b899c000000e85918c0024885c00f843d0100008b982c5f00004889f931d2e83040f8fd" },
    Check { what: "wanted set max level", at: WANTED_SET_MAX_LEVEL, hex: "56574883ec28890d40167f0483f9067c138b0d255c6104890d2b167f044883c4285f5ec3" },
    Check { what: "gps waypoint get", at: GPS_WAYPOINT_GET, hex: "488b05011b7706c3cccccccccccccccc" },
    Check { what: "gps waypoint active", at: GPS_WAYPOINT_ACTIVE, hex: "48837908000f95c00a412ec3cccccccc" },
    Check { what: "gps waypoint set", at: GPS_WAYPOINT_SET, hex: "41574156565755534883ec78c5f8297c2460c5f829742450488b41084c89c34889ce488d79084885c0743d80b84a0100" },
    Check { what: "get ground z", at: GET_GROUND_Z, hex: "41565657534881ec080e0000c578298424f00d0000c5f829bc24e00d0000c5f829b424d00d0000c4637921c110c4e339" },
    Check { what: "entity set world pos", at: ENTITY_SET_WORLD_POS, hex: "4157415641554154565755534883ec58408aac24c00000004889ce4489cb4889" },
    Check { what: "vehicle set world pos", at: VEH_SET_WORLD_POS, hex: "5657534881ec900000008a9c24d0000000448844243044884c24314889ce885c" },
    Check { what: "advance clock", at: ADVANCE_CLOCK, hex: "4156565755534883ec304489c689d789cb4c8d7424204c89f189da4189f84189f1e8ba7dea01488d0dc393b407e87e7eea014c89f189c5e8747eea0139e87d11488d0d9993b407ba01000000e87f96190289d989fa4189f0e8e3feffff904883c4305b5d5f5e415ec3" },
    Check { what: "set clock thunk", at: 0x301_3920, hex: "e9fb61aafe" },
    Check { what: "set clock", at: SET_CLOCK_EXACT, hex: "5657534883ec50c5fc100591320a094589c14189d089ca488d742430488d0d8d320a09488d3d76320a09c5fc1106c744242000000000c5f877e8c21b4003c605" },
    Check { what: "clock update", at: CLOCK_UPDATE, hex: "565755534883ec58c5f8297c2440c5f829742430c60565dfdc0700e8200e0eff488d0de9ac6409bab207000089c6e8ddfce30389c32b0509089f06c5fa2ac0c5fa593d197dc404890593888607e89e23b2ff89c789c0803dd3c16a0900891de1079f06c4e1f22af0c5c259c6c5fa1105940505077539e87595a60384c07530803dabc16a09007527e85317b00184c07512833d94079f06017409803d99079f06017521" },
    Check { what: "camera viewport update", at: CAMERA_VIEWPORT_UPDATE, hex: "41565657534883ec48c5f8297424304c89c64889d34889cf4885d2740b488b034889d9ff5020eb0231c04889f1488986" },
    Check { what: "camera frame position", at: CAMERA_FRAME_POSITION, hex: "c5f96f4130c5f969c8c5f172e110c5f85bc9c5f1c6f103c4e2799835b0537301" },
    Check { what: "camera frame from the active camera", at: CAMERA_FRAME_FROM_ACTIVE, hex: "488d1531b45a094889f9e899dd9204488b1562fae3084889f94989f0e8b72cfa03" },
    Check { what: "camera frame fov copy", at: CAMERA_FRAME_FOV_COPY, hex: "c5fa104250c5f82e052b74c1000f8201010000c5fa100d45cedb00c5f82ec80f82ef000000c5fa114150" },
    Check { what: "camera motion", at: CAMERA_MOTION, hex: "c55059d3c5f8292d56f49608c5782915ee61f008" },
    Check { what: "viewport previous frame flag", at: VIEWPORT_PREVIOUS, hex: "f686a0080000080f8419020000c5fa109680080000c5f96e8688080000c5fa10a684080000c5fa10ae8c080000c5f96e7f58c5fa104f50" },
    Check { what: "focus set pos and vel", at: FOCUS_SET_POS_AND_VEL, hex: "c705b66f3f0802000000c5f82801c5f82905ba6f3f08c5f82802c5f82905be6f" },
    Check { what: "focus set pop override", at: FOCUS_SET_POP_OVERRIDE, hex: "443905d96f3f087f1f448905d06f3f08c5f82801c5f82905a46f3f08c5f82802" },
    Check { what: "focus clear pop override", at: FOCUS_CLEAR_POP_OVERRIDE, hex: "390daa6f3f08750ac7059e6f3f0800000000c3cccccccccc" },
    Check { what: "focus clear default", at: FOCUS_CLEAR_DEFAULT, hex: "c705161a2d0500000000c3cccccccccc" },
    Check { what: "entity freeze flag", at: ENTITY_FREEZE_GROUP + 0x109, hex: "808ee8000000014889f1ba080000004531c041b101488b06ff90e0010000e93cffffff80a6e8000000fe" },
    Check { what: "set weather immediate", at: WEATHER_SET_IMMEDIATE, hex: "56574883ec28390d14407d08764f89d689cfe8c9eaffff89f289f9c70543437d080000000083e202d1eae851e8a1ffc5f057c9b9ffffffff41b001893def427d08893ded427d08893d1f437d08e8feefffff4080e601408835ef427d084883c4285f5ec3" },
    Check { what: "weather table", at: WEATHER_FIND_BY_HASH, hex: "8b05be0ce7084885c0741d488b15b60ce7084531c042390cc27505428b4cc20449ffc04c39c075ed8b15420ce708b8ffffffff4885d2741b4c8b0d690ce7084531c0413909740d49ffc04983c1384c39c275efc34489c0c3" },
    Check { what: "weather clear forced", at: WEATHER_CLEAR_FORCED, hex: "4883ec28c5f057c9b9ffffffff41b001c70542537d08ffffffffe821000000c6053a537d080031c94883c428e97fffffff" },
    Check { what: "weather clear override", at: WEATHER_CLEAR_OVERRIDE, hex: "833de1437d0800785ec705d5437d08ffffffff8b0d83417d0885c9780aba01000000e909feffff48630d9e417d08448b0dbb3e7d0831d24c8d05123e7d08428d4409ff41f7f14863c2420fb68400a4000000890508417d08420fb68401a40000008905fd407d08c3" },
];

/// The checks every cheat needs (the queue and the player).
const ALWAYS: [&str; 4] = ["task queue", "closure copy", "empty function", "player ped"];

const HEALTH: [&str; 5] = [
    "heal cheat",
    "heal guard",
    "health refill",
    "health component",
    "health values",
];

/// What a vehicle's invincibility calls (the player's calls it too when the
/// entity turns out to be a vehicle).
const VEHICLE_PROOFS: [&str; 6] = [
    "ecs damageable component",
    "entity ensure damageable component",
    "vehicle damage flags",
    "vehicle ecs component manager",
    "entity ensure proofs component",
    "entity get proofs component",
];

const REPAIR: [&str; 4] = [
    "vehicle repair cheat",
    "vehicle repair",
    "vehicle parts",
    "part repair",
];

/// What the camera hook needs: the function it hooks and what that
/// function is handed.
const CAMERA: [&str; 3] = [
    "camera viewport update",
    "camera frame position",
    "camera frame from the active camera",
];

/// The checks of each cheat besides [`ALWAYS`].
fn needs(cheat: Cheat) -> Vec<&'static str> {
    match cheat {
        Cheat::Heal => HEALTH.to_vec(),
        Cheat::Invincible(_) => {
            let mut all = HEALTH.to_vec();
            all.extend([
                "entity enable invincibility",
                "entity disable invincibility",
                "entity set full invincible",
                "entity apply damage proof mask",
            ]);
            all.extend(VEHICLE_PROOFS);
            all
        }
        Cheat::VehicleInvincible(_) => [&REPAIR[..], &VEHICLE_PROOFS[..]].concat(),
        Cheat::RepairVehicle => REPAIR.to_vec(),
        Cheat::InfiniteAmmo(_) => vec![
            "equipped weapon",
            "vehicle weapon",
            "set ammo in clip",
            "ped weapon manager",
            "ped infinite clip flag",
            "inventory infinite ammo flag",
        ],
        Cheat::NeverWanted(_) => {
            vec![
                "set wanted level",
                "wanted component",
                "raise wanted level",
                "wanted set max level",
            ]
        }
        Cheat::ClearWanted => vec!["set wanted level", "wanted component", "raise wanted level"],
        Cheat::TeleportWaypoint => vec![
            "gps waypoint get",
            "gps waypoint active",
            "gps waypoint set",
            "get ground z",
            "entity set world pos",
            "vehicle set world pos",
            "entity freeze flag",
        ],
        Cheat::FreeCam(_) => {
            let mut all = CAMERA.to_vec();
            all.extend([
                "camera frame fov copy",
                "camera motion",
                "viewport previous frame flag",
                "focus set pos and vel",
                "focus set pop override",
                "focus clear pop override",
                "focus clear default",
                "entity freeze flag",
            ]);
            all
        }
        Cheat::TeleportToFreeCam => {
            let mut all = CAMERA.to_vec();
            all.extend([
                "entity set world pos",
                "vehicle set world pos",
                "entity freeze flag",
            ]);
            all
        }
        Cheat::FieldOfView(_) => {
            let mut all = CAMERA.to_vec();
            all.push("camera frame fov copy");
            all
        }
        Cheat::HourForward | Cheat::HourBack => {
            vec!["advance clock", "set clock thunk", "set clock"]
        }
        Cheat::FreezeClock(_) => vec!["clock update"],
        Cheat::NextWeather => vec!["set weather immediate", "weather table"],
        // The override's clear goes on to the immediate set when a type is
        // still forced; that function's bytes also hold the lock's and the
        // hold's addresses written here.
        Cheat::DynamicWeather => vec![
            "weather clear forced",
            "weather clear override",
            "set weather immediate",
        ],
    }
}

/// `hex` as bytes.
fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2)
        .filter_map(|i| u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok())
        .collect()
}

/// `mov r64, gs:[0x58]` (not into rsp) at the start of `c`: the loads the
/// loader's TLS pass rewrites (`victory_loader`'s `tls`).
fn is_tls_load(c: &[u8]) -> bool {
    if c.len() < 9 {
        return false;
    }
    let rex = c[1];
    let reg = ((c[3] >> 3) & 7) | if rex & 4 != 0 { 8 } else { 0 };
    c[0] == 0x65
        && (rex == 0x48 || rex == 0x4c)
        && c[2] == 0x8b
        && c[3] & 0xc7 == 0x04
        && c[4..9] == [0x25, 0x58, 0, 0, 0]
        && reg != 4
}

/// What the TLS pass writes over such a load: `call thunk ; nop4`.
fn is_redirected_load(c: &[u8]) -> bool {
    c.len() >= 9 && c[0] == 0xe8 && c[5..9] == [0x0f, 0x1f, 0x40, 0x00]
}

/// Whether `live` is `expected` as the loader leaves the game's code: a TLS
/// load either as it is or redirected, every other byte the same.
pub(super) fn same_code(live: &[u8], expected: &[u8]) -> bool {
    if live.len() != expected.len() {
        return false;
    }
    let mut i = 0;
    while i < expected.len() {
        if is_tls_load(&expected[i..])
            && (live[i..i + 9] == expected[i..i + 9] || is_redirected_load(&live[i..]))
        {
            i += 9;
        } else if live[i] == expected[i] {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

/// Which cheats the image of `size` bytes at `base` allows: each, and why
/// not when it does not. Each differing function is logged.
///
/// # Safety
/// The image is mapped.
pub(super) unsafe fn verify(base: usize, size: usize) -> Vec<(Cheat, Result<(), String>)> {
    let mut differ: Vec<&str> = Vec::new();
    for c in &CHECKS {
        let expected = bytes(c.hex);
        let fits =
            c.at.checked_add(expected.len())
                .is_some_and(|end| end <= size);
        // SAFETY: inside the mapped image (checked first).
        let same = fits
            && same_code(
                unsafe { std::slice::from_raw_parts((base + c.at) as *const u8, expected.len()) },
                &expected,
            );
        if !same {
            tracing::info!(
                what = c.what,
                at = format_args!("{:#x}", c.at),
                "title cheats: the game's code differs from the expected"
            );
            differ.push(c.what);
        }
    }
    Cheat::ALL
        .iter()
        .map(|&cheat| {
            let needed = needs(cheat);
            let bad: Vec<&str> = ALWAYS
                .iter()
                .chain(&needed)
                .copied()
                .filter(|n| differ.contains(n))
                .collect();
            let allowed = if bad.is_empty() {
                Ok(())
            } else {
                Err(format!(
                    "the game's code is not the one expected ({})",
                    bad.join(", ")
                ))
            };
            (cheat, allowed)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_needed_check_is_in_the_table() {
        for &cheat in &Cheat::ALL {
            for name in ALWAYS.iter().chain(&needs(cheat)) {
                assert!(CHECKS.iter().any(|c| c.what == *name), "{name}");
            }
        }
        for c in &CHECKS {
            assert_eq!(c.hex.len() % 2, 0, "{}", c.what);
            assert_eq!(bytes(c.hex).len() * 2, c.hex.len(), "{}", c.what);
        }
    }

    #[test]
    fn a_redirected_tls_load_is_the_same_code() {
        let expected = bytes(
            "4889d765488b142558000000", /* mov rdi, rdx ; mov rdx, gs:[58h] */
        );
        let mut live = expected.clone();
        assert!(same_code(&live, &expected));
        live[3..12].copy_from_slice(&[0xe8, 1, 2, 3, 4, 0x0f, 0x1f, 0x40, 0x00]);
        assert!(same_code(&live, &expected));
        live[0] = 0x90;
        assert!(!same_code(&live, &expected));
        assert!(!same_code(&live[..4], &expected));
    }
}
