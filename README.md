# VIctory on AMD Radeon, on Linux (Proton/Wine)

A fork of [VIctory](https://github.com/Marvisak/VIctory), a compatibility layer that runs an
Xbox Series title natively on a PC from files the user supplies. This branch (`linux-wine`)
runs it on Linux under Proton with vkd3d-proton, on AMD Radeon cards (RADV), ray tracing off.

**This repository contains no game files, code or assets.** You need your own copy of the
game. It is not affiliated with or endorsed by the game's developer or publisher.

## Performance (2026-12-08)

One PC: Radeon RX 7900 GRE 16 GB, Ryzen 9 9900X, 46 GB RAM, CachyOS (kernel 7.3.7), Mesa
26.3.1, Proton Experimental. Series X profile, ray tracing off, from `scripts/play-1080p.sh`
with the frame limit lifted. "Card busy" is the share of the time the card spends on the game's
frames: at 100 % the card is what limits the frame rate, below it our processor side is.

A 1920x1080 picture (the script as it is):

| Scene | Average | p90 low | Worst second | Card busy |
|---|---|---|---|---|
| Café and police cutscene | **72 fps** | 57 | 50 | 95 % |
| Lucia's interview (cutscene) | **100 fps** | 92 | 63 | 100 % |
| The pool (a crowded outdoor shot) | **36 fps** | 26 | 26 | 77 % |
| Jason's boat (cutscene) | **60 fps** | 52 | 49 | 99 % |
| That whole run, 30 to 195 s | **79 fps** | 56 | 26 | |
| Free roam, standing in a town car park (2026-12-07) | **65 to 68 fps** | 58 to 60 | | 94 % |

A 3840x2160 picture (`scripts/play-lab.sh`: drawn at 2560x1440, FSR 3.1.6 `quality`):

| Scene | Average | p90 low | Worst second | Card busy |
|---|---|---|---|---|
| Café and police cutscene | **41 fps** | 35 | 32 | 98 % |
| Lucia's interview (cutscene) | **49 fps** | 43 | 38 | 100 % |
| The pool (a crowded outdoor shot) | **25 fps** | 18 | 19 | 74 % |
| Jason's boat (cutscene) | **38 fps** | 34 | 33 | 99 % |
| That whole run, 30 to 195 s | **43 fps** | 35 | 19 | |

"p90 low" is the frame rate of the slowest tenth of the frames. The cutscenes are the mean of
three runs of 215 s from our own save at each size (runs cmp-i131-r1 to r3 and cmp-i131-g1 to
g3; they differ by 0.3 to 1 fps); the car park is a save another player shared, measured on
2026-12-07 before the last changes (runs 1173, 1183) and not again.

What is in these figures:

- **The script limits the title to 60 fps.** The tables are with
  `VICTORY_FRAME_INTERVAL_MS=8.333` (and MangoHud's own limit lifted,
  `MANGOHUD_CONFIG=read_cfg,fps_limit=0`); as launched, the interview and the café stop at 60.
- **The picture is upscaled**: at 1920x1080 it is drawn at 1129x635 and brought up by FSR 3.1.6
  (`balanced`).
- **The detail is reduced**: two shadow cascades, low shadows, nearer levels of detail, small
  objects culled (58 -> 64 fps in the car park), and three of the title's ray-tracing passes
  that find nothing with ray tracing off are left out.
- **The pool is the slow scene at both sizes**, and the card is not what holds it there (74 to
  77 % busy): 5,800 to 9,300 draws a frame, paced by our processor side
  ([docs/linux-wine.md](docs/linux-wine.md), issue #131).
- **Memory**: 11 to 13 GB of the card's 16 GB, about 16 GB of RAM for the process.
- **Not measured with these settings**: driving through town (about 30 fps driven on
  2026-12-04, before the detail was reduced), a long session, another card.

It was 2.3 fps in the first scene before this work, and about 30 when the game was first
played through its opening on 2026-11-28 ([docs/playability.md](docs/playability.md)).

## What works, and what does not

Played from Lucia's prison prologue into Jason's first mission on the boat, and in free roam
from a shared save (walking, driving). No crash and no card reset in the 69 measured runs of
2026-12-07; one launch hung the card on 2026-11-26, cause not found.

Known to be wrong (the issues of this repository have the detail):

- Shadow edges are grainy on the road while driving (#114).
- Dark rectangles can show under boats (#115), and the lead's decorations at the boat come out
  wrong in about one run in four (#77).
- Textures of what just came into view can arrive late; the first run of a new build stutters
  while the driver makes pipelines.
- Ray tracing is not worked on in this branch.

## Run it on Linux

You need a Vulkan driver with mesh shaders, Steam's Proton Experimental (`PROTON=<folder>`
names another), Microsoft's 64-bit `d3dcompiler_47.dll` (`D3DCOMPILER=<path>`), Rust with the
`x86_64-pc-windows-msvc` target, [cargo-xwin](https://github.com/rust-cross/cargo-xwin), and
your own dump of the title.

```sh
git clone https://github.com/borntofrag34/VIctory-AMD-Linux
cd VIctory-AMD-Linux
cp victory.example.toml victory.toml     # then set your paths as Wine sees them (Z:\home\...), outside this folder
cargo xwin build --locked --profile diag -p victory --features diagnostics --target x86_64-pc-windows-msvc
scripts/play.sh --cmd shaders            # every shader of the title translated, once
GAME_EXE=<your copy's executable> scripts/play-1080p.sh
scripts/play-1080p.sh --warm             # after a first run: every pipeline it met made ahead, with a running count
```

- `scripts/play-1080p.sh`: 1920x1080, the fastest settings measured. `KEY=VALUE` words after
  it change a setting; they are described at the top of the script, and every `VICTORY_...`
  switch in a comment where the code reads it.
- `scripts/play-1080p.sh VICTORY_OUTPUT=2560x1440`: the same on a 1440p screen, the interface
  at its own size there too.
- `scripts/play-lab.sh`: 3840x2160 drawn at 2560x1440 ([docs/lab.md](docs/lab.md)).
- `scripts/play.sh`: the plain launcher (`--safe` leaves out the newest ways, `--start` goes
  into the first scene without the keyboard).
- `VICTORY_SCREEN=<output>` puts the window on another monitor than the primary one.
- FSR: put AMD's `amd_fidelityfx_upscaler_dx12.dll` in `~/.local/share/victory/fidelityfx/`
  (`FIDELITYFX_DIR=<folder>`), and optionally the `amdxcffx64.dll` of AMD's Windows driver in
  `~/.local/share/victory/`. Without the first, the title's own upscaler is used.

Windows: [docs/windows.md](docs/windows.md) (figures of 2026-11-26, not taken again since).

## Read more

| | |
|---|---|
| [docs/linux-wine.md](docs/linux-wine.md) | Everything found and measured under Wine, with the run behind each figure |
| [docs/series-x-s.md](docs/series-x-s.md) | Frame-time work since December: FSR, the card's side, the processor's side |
| [docs/findings.md](docs/findings.md) | What is different in this fork, and why |
| [docs/architecture.md](docs/architecture.md) | How the layer is put together |
| [docs/replay.md](docs/replay.md) | Recording a frame and replaying it |
| [docs/playability.md](docs/playability.md) | The first playthrough, step by step (2026-11-28) |
| [docs/lab.md](docs/lab.md) | PortWatch Lab settings and figures (4K from 1440p) |
| [docs/windows.md](docs/windows.md) | Windows: figures of 2026-11-26, how to run, FSR presets, switches |
| [docs/README-fxceless.md](docs/README-fxceless.md) | Commands and debugging switches, from the fork this one started from |

## What is different here

- The title's list calls are written down on its threads and translated by eight threads of
  ours; submissions are prepared and joined by a thread of ours.
- What shaders wrote comes back to title memory beside the write guards, on its own thread.
- The title's writes are caught cheaply: one view opened at a fault, blocks that rest.
- Textures go up on a copy queue of their own, which ended a device loss every 15 minutes.
- Under Wine: the title's pages shown with the host's `mmap`, its graphics pages as one
  mapping for amdgpu, compute passes that wait for their pipeline.
- A frame can be recorded and replayed with per-pass times.

## Credits

This is a tree of other people's work with more on top. The history is kept, and
commits taken from elsewhere name the commit and its author.

- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and its
  contributors: the loader, the runtime services, the Direct3D 12 back end and
  the shader recompiler.
- **[fxceless/victory-fork](https://github.com/fxceless/victory-fork)**: the fork
  this one started from, and the people whose pull requests it carries.
- **[DexNom/VIctory](https://github.com/DexNom/VIctory)**: ray tracing fixes,
  cube gradients, sparse textures.
- **[Belobug/VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD)**:
  the ambient light idea, pipeline workers, and work by romainhedouin.
- **[FQY55kai/ZJOU-VICTORY](https://github.com/FQY55kai/ZJOU-VICTORY)**.
- **[myokex/victory-amd](https://github.com/myokex/victory-amd)**: the guard over
  every view of a page (with Spexivus, joroyt and tightfall), and Joshua Odom's
  reads into title memory.
- **Geckomacabre** and **cxy0072019-sketch**: the texture read-back.
- **[kroeeee-eeee/RDNA-proton-line](https://github.com/kroeeee-eeee/RDNA-proton-line)**:
  DirectStorage's zlib streams through libdeflate.
- Third-party code built in from source: [libdeflate](https://github.com/ebiggers/libdeflate)
  (MIT, Copyright 2016 Eric Biggers, 2024 Google LLC) through the crates `libdeflate-sys` and
  `libdeflater` (Apache-2.0), pinned to 1.26.1 in `Cargo.lock`, for
  `VICTORY_DSTORAGE_LIBDEFLATE`; its `build.rs` only compiles libdeflate's C files.
- **[XCL](https://github.com/ivall/xcl)** (GPL-2.0-only) was read for how the same
  title behaves under another layer; no code of it is here.
- This fork's changes were made with [Claude Code](https://claude.com/claude-code).

## License

GPL-3.0-or-later, as VIctory. See [LICENSE](LICENSE); the one file that is not
covered is named in [docs/asset-policy.md](docs/asset-policy.md).
