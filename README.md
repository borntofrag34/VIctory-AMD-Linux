# VIctory on AMD Radeon, on Linux (Proton/Wine)

## Performance today (2026-12-07)

One PC: Radeon RX 7900 GRE 16 GB, Ryzen 9 9900X, 46 GB RAM, CachyOS (kernel 7.3.7), Mesa 26.3.1
(RADV), Proton Experimental, vkd3d-proton. Series X profile, ray tracing off, a 1920x1080
picture: `scripts/play-1080p.sh` as it is on this branch, with the frame limit lifted
(`VICTORY_FRAME_INTERVAL_MS=8.333`, see below).

| Scene | Average | p90 low | Worst second | Card busy |
|---|---|---|---|---|
| Café and police cutscene | **65 fps** | 48 | 46 | 91 % |
| Lucia's interview (cutscene) | **95 fps** | 82 | 49 | 98 % |
| The pool (a crowded outdoor shot) | **33 fps** | 24 | 24 | 72 % |
| Jason's boat (cutscene) | **55 fps** | 46 | 45 | 95 % |
| That whole run, 30 to 195 s | **73 fps** | 50 | 23 | |
| Free roam, standing in a town car park | **65 to 68 fps** | 58 to 60 | | 94 % |

"p90 low" is the frame rate of the slowest tenth of the frames; "worst second" the fewest
frames shown in one second. The cutscenes are the mean of six runs of 200 s from our save in
Jason's first mission (runs 1175-1190, three and three, each scene the same seconds of every
run; the runs differ by 0.2 to 0.5 fps, 2 fps in the boat scene); the car park is a save
another player shared, two runs (1173, 1183). No crash and no card reset in the 69 runs of
that day.

What these figures are, and are not:

- **The script limits the title to 60 fps** (`VICTORY_FRAME_INTERVAL_MS=16.667`, its default):
  as launched without a setting, the interview and the café stop at 60. The table is with
  `scripts/play-1080p.sh VICTORY_FRAME_INTERVAL_MS=8.333`, and MangoHud's own limit lifted if
  its config has one (`MANGOHUD_CONFIG=read_cfg,fps_limit=0`).
- **The picture is upscaled**: the title draws 1129x635 and the AMD driver's FSR (its "4.1.2"
  provider, `balanced`) makes 1920x1080 of it. Proton's own FSR 4.1.1, which runs FSR 4's
  network, costs about 5 ms a frame more at 4K (42.8 -> 35.7 fps, 2026-12-05).
- **The detail is reduced**: two shadow cascades, low shadows, a level-of-detail scale of 0.35
  and small objects culled (`VICTORY_SHADOW_CASCADES=2 VICTORY_LOD_SCALE=0.35
  VICTORY_LOW_SHADOWS=low VICTORY_SMALL_CULL=2.5`, worth 58 -> 64 fps in the car park).
- **Who sets the pace**: the card in the interview and on the boat, our own processor side at
  the pool (the thread that submits the title's work to the card), both at the café.
- **Memory**: 11.2 to 12.9 GB of the card's 16 GB in use; the process holds about 16 GB of RAM.
- **Not measured with these settings**: driving through town (about 30 fps driven and 43 to 45
  standing in a street on 2026-12-04, before the detail was reduced), a long session, 4K
  output (32 fps in town and on the boat at 3840x2160 from 2560x1440 on 2026-12-01, below),
  ray tracing, another card.

The runs, the tools and what was tried are in [docs/series-x-s.md](docs/series-x-s.md) and
[docs/linux-wine.md](docs/linux-wine.md).

## Playability report: Linux, branch `linux-wine` (2026-11-28)

(As played that day, at about 30 fps; the frame rates above are the current ones.)


**Played, on Linux under Proton, through Lucia's prison prologue and into Jason's first
mission (driving the boat after the plane), with a controlled character, at about 30 fps
at 1920x1080.** One PC, one
session (run 242, about 12 minutes of game time), started from a save in the prison
cell. Ray tracing off. No game files are in this repository.

- **PC:** AMD Radeon RX 7900 GRE 16 GB, Ryzen 9 9900X, 46 GB RAM, CachyOS Linux,
  Mesa 26.3.1 (RADV), Proton Experimental (Wine 11), vkd3d-proton 3.2.0.
- **How it was run:** `scripts/play-1080p.sh` (Series X profile, the picture made at
  1920x1080 and run through FSR 4.1.1 `native` as anti-aliasing, the interface on its
  own plane). The character was steered with the layer's stand-in pad (W/A/S/D left
  stick, I/J/K/L camera, Z/C triggers, Enter for A), driven live through
  `VICTORY_KEYS_FILE` (diagnostics builds; `crates/victory-hle/src/modules/gameinput.rs`).

What happened, in order (the game's own objectives and subtitles, in the French
version played):

1. The prison cell: the move/camera hint shows, the character turns and walks.
2. Objective "approach a fellow inmate to interact with her": walked to an inmate at a
   table; the interaction plays.
3. Objective "go with the prison guard": followed C.O. Wilson out of the dormitory,
   through the common room and a barred gate, down the corridors.
4. The parole office cutscene ("Lucia Caminos?", "a supervised release programme").
5. Out of prison: the cutscene of Lucia loading a pistol, then outside by day in front
   of the shops.
6. **First mission: the hold-up of a cheque-cashing shop ("CAJERO")**, the clerk
   on his knees, the aiming tutorial on screen. Stopped there: the stand-in pad's left
   trigger did not satisfy the tutorial's aim step in this session.
7. The game saved on; the next session (run 252) played on from there through the
   cutscenes of the parole office, the arrest, and Jason's introduction (a man loading a
   case into a car, the seaplane in the marshes, Jason and his partner on a boat).
8. **Jason's first mission on the water:** the player drives the boat (minimap, compass,
   objective "follow the plane", radio dialogue), with the wake, spray and sea drawn and
   lit. Run aground twice in the mangrove from blind input; the game showed its own
   "failed: the boat could not be driven" screen and the retry from the checkpoint,
   which played on. Boat at 38.2 ms a frame (26 fps), its cutscenes 33.3 ms (30 fps).

Frame times over the same session (median of the layer's report lines): the café
cutscene 37.3 ms (27 fps), the prison 31.0 ms (32 fps), its corridors 26.9 ms (37 fps),
the shop 44.0 ms (23 fps); in the prison scene measured on its own, 28.2 ms (35 fps,
runs 237-240). **Stability:** no crash, no device lost, nothing in the kernel log over
this session, the 420 s run through the intro to the "PROLOGUE" card (run 215) and
some sixty measured runs since 2026-11-27. One launch on 2026-11-26 hung the GPU
(amdgpu ring timeout); not seen since, cause not found.

**Rendering, honestly:** faces, hair, skin, clothes, rooms and daylight streets are
drawn and lit; FSR 4 at the output size keeps faces and fabric sharp. Fixed since the
playthrough (2026-11-28): **eyes and glasses no longer glow white indoors**. Without ray
tracing, reflection rays found nothing and took the sky's light, 100 to 1,000 times the
room's; they now take the room's light along the reflected direction
(`VICTORY_AMBIENT_SPECULAR`, after VIctory-NVIDIA). And 4,213 shaders that branched the
wrong way on two AMD compare instructions now take the right side (s_min/s_max, after
Vice-Tay and leotux), which took the last glints out of the eyes. Still open: in bright
interiors the player and lit surfaces can blow out to white, some rooms are too dark,
and textures can arrive late after a scene change.

Every figure is from `docs/linux-wine.md` on this branch, with the run behind it.

---

A fork of [VIctory](https://github.com/Marvisak/VIctory), a compatibility layer
that runs an Xbox Series title natively on Windows from files the user supplies.

## The goal

**The Series X version at 4K output (drawn at 1440p) with ray tracing on,
looking the way it does on the Xbox**, on an AMD RX 7900 XTX first.

In this order:

1. **A correct picture.** Textures and models reach full detail and stay there
   (no pop-in or pop-out, no flickering trees), and ray-traced lighting is right:
   not too dark, not too bright, no flicker.
2. **Then the frame rate:** 30 fps or more with ray tracing on, then as high a
   frame rate and as low frame times as the PC allows.
3. **Then smaller PCs:** 32 GB (later 16 GB) of RAM and smaller cards.

The way there is **porting, not emulating**: patching the title's renderer so it
behaves the way a PC renderer does, rather than having the layer watch and copy
the console's shared memory every frame. Shaders are translated ahead of time
into a versioned store that is kept between builds. The Series S profile and
ray tracing off stay available.

**This repository contains no game files, code or assets.** You need your own
copy of the game. It is not affiliated with or endorsed by the game's developer
or publisher.

## Where it stands (2026-11-26)

Tested on one machine only: Windows 11, Intel i9-12900K, 64 GB RAM, Radeon
RX 7900 XTX, renderer patches 1, 2, 5, 6 and 7 on. Runs of 270 s in a city
street: standing still, then walking and turning the camera.

| Version | Standing | Walking | RAM |
|---|---|---|---|
| **Series X, 4K drawn at 1440p, ray tracing on (the goal)** | 99 ms (10 fps) | ~110 ms (9 fps) | 45 GB |
| Series X, 4K drawn at 1440p, ray tracing off | 49 ms (20 fps) | ~62 ms (16 fps) | 45 GB |
| Series X, 1080p output, ray tracing off | 40 ms (25 fps) | ~43 ms (23 fps) | 42 GB |
| Series S, ray tracing off | 43 ms (23 fps) | ~64 ms (16 fps) | 37 GB |

Fixed 2026-11-26: trees and palms dropping out for a few frames, and most of the
lighting swinging between too dark and too bright in lamp-lit rooms. Both came from
indirect draws whose arguments sit in renderer patch 1's in-place memory being
prepared before the title's culling had written them; they are now prepared one at
a time right before they run (`VICTORY_PORT_CONSTANTS_ORDER`, on by default, about
2-5 ms). Rooms lit only by bounced light are no longer black with ray tracing
(`VICTORY_AMBIENT_RT=0.7,1.5`, which `Play-Watched.ps1 -RayTracing` sets).

Still open: models and textures stay at their lowest detail for a long time while
the title streams (worst in the intro): the title paces its streaming by its own
frames, so it loads about three times slower at 10 fps than at 30; ray-traced
structures of moving objects are partly corrupt (the rays follow some 450 stray
pointers a frame).

Earlier measurements with ray tracing off:

| | |
|---|---|
| City street, Series S profile, renderer patches 1, 2, 5, 6 and 7 on | about 45 ms a frame (about 22 fps, 44.9 ms in run merge-5) |
| Same, patches 1, 2, 5 and 6 | 45.6 ms, p95 47 ms |
| Same, patches 1, 2 and 5 | 47.3 ms (about 21 fps), p95 49 ms |
| Series X profile, patches 1+2 | about 53 ms (about 19 fps) |
| Same scene before the patches | 57-75 ms (13-17 fps) |
| Shaders the title uses that translate | all of them (25,790 of 25,985; the rest are unused geometry shaders) |
| Memory | about 30 GB of private memory, 10.5 GB of VRAM: **64 GB of RAM recommended** for now |

It started at 280 ms a frame in the same scenes three days earlier. What sets
the frame now is the one thread that submits the title's work to the card
(about 40 ms); the card itself needs about 36 ms and now waits about 7 ms a frame with nothing queued.

### Renderer patches (off by default while they are tested)

| Switch | What it does |
|---|---|
| `VICTORY_PORT_CONSTANTS=1` | The title's 174 MB constants heap is read by the card where the title writes it: no uploads, no fills |
| `VICTORY_PORT_DESCRIPTORS=1` | The title's descriptor-table stores are patched (byte-checked) to report the slots they write, instead of a scan of ~600,000 slots a frame |
| `VICTORY_PORT_CBV=1` | Translated shaders read constant buffers in place as raw bytes (~22,000 fills a frame to none; -4.7 ms) |
| `VICTORY_PORT_GUARD=1` | The write guards' lock is shared by faults and refreshes, with a claim per 64 KiB block; the submission's planning runs beside it (title threads' waits 29 ms to ~2 ms a frame; -2 ms) |
| `VICTORY_PORT_JOURNAL=1` | The heaps' records are asked for at the title's submit, and the journal's notes are split into 64 parts with locks of their own (the submit thread's waits ~5 ms + 1 ms to ~0.3 ms; -1 to -3 ms) |

### Other switches

| Switch | What it does |
|---|---|
| `--console series-s` | The Series S profile: 1080p output, about 5 ms faster, a softer picture |
| `VICTORY_OUTPUT=1920x1080` | The title renders to that output size itself (Series X profile; about 16 ms less card time) |
| `VICTORY_FRAME_INTERVAL_MS=16.667` | Lets the title go above 30 fps (menus and videos reach 60; the game's clock stays right) |
| `VICTORY_AMBIENT_SETTLE` | How fast light settles after walking indoors (on by default, `250,3`; `0` turns it off) |
| `VICTORY_TEXTURE_STORE=1` | Converted textures kept between runs (about 8 ms a frame for now: off) |

What is known to be wrong:

- Trees, signs and far objects flicker in the distance in some places.
- Lighting is too bright or too dark after walking indoors, until the title has
  run for a while; rooms with little direct light are too dark without `-RayTracing`.
- Textures of what just came into view appear late while the title streams.
- The first run of a new build stutters while the driver makes pipelines
  (`victory warm` makes them ahead).
- Recording a frame in the world makes the title's own watchdog end it.

## How to run it

You need Windows 10/11 x64, a CPU with AVX2, a Direct3D 12 GPU with shader
model 6.6 and mesh shaders, Rust (the toolchain is pinned), the MSVC build
tools, and your own dump of the title.

```powershell
git clone https://github.com/borntofrag34/VIctory-AMD-Linux
cd VIctory-AMD-Linux
copy victory.example.toml victory.toml      # then set your paths, outside this folder
cargo build --locked --profile diag -p victory --features diagnostics
scripts\play.ps1 -Exe <path of your copy's executable>
```

`scripts\play.ps1 -Safe` leaves out the newest, faster ways; try it first when
something is wrong. `-RayTracing` turns the title's ray-traced indirect light on.

For PC FSR 4.1.2, set `[paths].fidelityfx_dir` in `victory.toml` or
`VICTORY_FIDELITYFX_DIR` to the folder containing AMD's signed
`amd_fidelityfx_upscaler_dx12.dll`. Use the DirectX 12 upscaler in
`Kits/FidelityFX/signedbin`. [AMD FSR SDK 2.4.0](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/tree/v2.4.0/Kits/FidelityFX/signedbin)

`scripts\play.ps1 -Exe <path> -Fsr4K quality` selects 2560×1440 input for
the retail 1.0.2.1 Series X 4K SDR profile. `balanced` selects 2258×1270
and `performance` selects 1920×1080. All three output 3840×2160. With
`victory run` directly, set `VICTORY_FSR_4K` to the preset name; `native`
(not in the launcher) renders at the output's own size, FidelityFX as
anti-aliasing, and `ultra_performance` at a third of it (1280×720 for 4K). With `VICTORY_OUTPUT=<width>x<height>` beside it (one of the
title's modes, as without a profile) that size is put out instead and the
preset's share of it rendered: `VICTORY_OUTPUT=1920x1080` with `quality`
renders 1280×720. `VICTORY_FSR_VERSION=<version>` asks the library for
another upscaler than 4.1.2 (`4.1.1`, `3.1.5`: what it or the driver offers;
the log lists them). An FSR 4 not offered is served by another FSR 4; FSR 3.1
not offered stops the run, never an FSR 4 in its place.
On Linux the FSR 4 served is the one in `amdxcffx64.dll`: Proton Experimental's
offers 4.1.1 (with its INT8 path for RDNA 3 cards). For 4.1.2, take the one in
AMD's Windows driver (26.11.2: `7z e whql-amd-software-adrenalin-edition-26.11.2-win11-c.exe
Packages/Drivers/Display/WT6A_INF/B026806/amdxcffx64.dll`) and put it at
`~/.local/share/victory/amdxcffx64.dll` (or name it with `FSR4_LIBRARY`):
`scripts/play-1080p.sh` copies it beside `victory.exe`, where Proton's
`amdxc64.dll` looks first. No `DXIL_SPIRV_CONFIG` is needed with either.
The log reports the provider at context creation and the actual input and
output sizes at the first successful temporal dispatch. The title profile
and PC FidelityFX bridge were ported from [DexNom/VIctory](https://github.com/DexNom/VIctory/commit/ab34a8b21477c94da2a6cf07249138e8bc84602e).

On a hybrid-graphics PC, the runtime and offline pipeline checks prefer a
high-performance adapter with Shader Model 6.6. The runtime logs its adapter
name, PCI vendor and device IDs, and dedicated VRAM. Set
`VICTORY_D3D12_ADAPTER` to a zero-based DXGI index or part of the adapter's
name to select it explicitly. With the launcher, pass
`-More @{VICTORY_D3D12_ADAPTER='NVIDIA'}`.

Before the first run, ahead of time (both can be stopped and go on later):

```powershell
target\diag\victory.exe shaders <the shader archives>   # every shader translated, minutes
target\diag\victory.exe warm --used                     # pipelines earlier runs drew with, for a new driver or build
```

Commands, debugging switches and upstream's own description:
[docs/README-fxceless.md](docs/README-fxceless.md). Every `VICTORY_...` switch is
described in a comment where it is read.

## Linux (Wine)

The same `victory.exe` runs under Wine with vkd3d-proton, started by
`scripts/play.sh`, the counterpart of `play.ps1`. Measured on one PC (Ryzen 9
9900X, Radeon RX 7900 GRE 16 GB with RADV of Mesa 26.3, Proton Experimental's
Wine 11, kernel 7.3), Series X profile, ray tracing off, in the title's first
scene: 2.3 frames a second before this work, 21 at 3840x2160, and 36 to 37 with
`scripts/play-1080p.sh` (the title rendering at 1920x1080, renderer patches 1,
2 and 5, the title let above its 30 frames a second) on 2026-11-28; since then
33 to 95 by scene, in "Performance today" at the top. Everything that is
Wine's alone is behind `on_wine()` or a switch and leaves Windows as it was.

You need a Vulkan driver with mesh shaders, Proton (its Wine, vkd3d-proton and
DXVK's `dxgi.dll` are copied into a prefix of their own; `PROTON=<folder>`
names another than Steam's Proton Experimental), Microsoft's 64-bit
`d3dcompiler_47.dll` (`D3DCOMPILER=<path>`; Wine's own cannot compile the
runtime's shaders), Rust with the `x86_64-pc-windows-msvc` target and
[cargo-xwin](https://github.com/rust-cross/cargo-xwin), and your own dump of
the title.

```sh
git clone https://github.com/borntofrag34/VIctory-AMD-Linux
cd VIctory-AMD-Linux
cp victory.example.toml victory.toml        # then set your paths as Wine sees them (Z:\home\...), outside this folder
cargo xwin build --locked --profile diag -p victory --features diagnostics --target x86_64-pc-windows-msvc
scripts/play.sh --cmd shaders                        # every shader of the title translated, once
scripts/play.sh <your copy's executable>             # as play.ps1 does
scripts/play-1080p.sh                                # GAME_EXE=<executable>: 1920x1080, the fastest settings measured
```

`scripts/play.sh --safe`, `--rt`, `--start` (into the first scene without the
keyboard) and `KEY=VALUE` settings are described at the top of the script;
`VICTORY_SCREEN=<output>` puts the window on another monitor than the primary
one.

### PortWatch Lab settings (`scripts/play-lab.sh`)

The [PortWatch Lab](https://portwatch-vi.xyz/lab/) compares builds at one setting:
a 3840x2160 output rendered at 2560x1440 and upscaled (FSR on Quality), no frame
generation. `scripts/play-lab.sh` is `play-1080p.sh` at that setting, with
MangoHud's counter on screen. The title puts out 3840x2160 itself (the log says
`render=[2560, 1440] output=[3840, 2160]` at FSR's first dispatch); on a smaller
monitor the window shows it shrunk, as the driver's supersampling would. No
gamescope is needed (and one try in a nested gamescope under GNOME ended the
desktop session).

```sh
VICTORY_SCREEN=HDMI-1 scripts/play-lab.sh               # GAME_EXE=<executable>
LAB_LOG=1 scripts/play-lab.sh                           # also a MangoHud frame-time log from 60 s, 10 minutes long
scripts/lab-frametimes.sh ~/Games/victory-logs/lab/<log>.csv   # that log as the CSV the report form reads
scripts/play-lab.sh VICTORY_CAPTURE='Z:\home\<you>\caps' VICTORY_CAPTURE_FULL=1 VICTORY_CAPTURE_FPS=1   # 4K PNGs with a counter
```

For the report: average, lowest and highest fps from MangoHud's counter or its log
(MangoHud's CSV has a `frametime` column the form does not look for, hence
`lab-frametimes.sh`); RAM as MangoHud's RAM line in play less the same line before the launch; VRAM from the log's "video memory as the
system counts it" lines (MangoHud reads 0 under Proton here); ray tracing off,
upscaler "FSR, on Quality", frame generation none. The 4K screenshot the evidence
channel asks for: `VICTORY_CAPTURE_FULL=1` saves the presented frames at their own
size (diagnostics builds), and `VICTORY_CAPTURE_FPS=1` draws the layer's own frame-rate
counter in their corner (MangoHud's is drawn after the frame is read back).

| Lab settings, RX 7900 GRE, Ryzen 9 9900X, 2026-12-01 | Average | 1% low | Frame (median) | Card busy | VRAM | RAM of the game |
|---|---|---|---|---|---|---|
| Jason's boat mission, run 457 (our save; 260 s logged) | 32.1 fps | 14.2 fps | 32.0 ms | 95 % | 14.8 GB | about 23 GB |
| Free roam in a town, run 458 (a shared save; 260 s logged) | 32.5 fps | 12.8 fps | 31.3 ms | 97 % | 14.2 GB | about 23 GB |

At 1080p the processor's submitting thread set the pace; at these settings the card
does (95-97 % busy), and the frame is about the same as at 1080p (boat 38 ms on
2026-11-28, town 25.6-26.8 ms on 2026-11-30): FSR's upscale fills time the card spent
waiting. The VRAM is what the system counts as in use, of 16 GB. The RAM is what the
game adds to the system's: 7 GB in use before, 30 GB in play (peak 32, MangoHud's
`ram_used`); the process's own resident set is 15-17 GB, which leaves out part of the
memory it shares. No crash or card hang in either run.

Video of these settings, 5 minutes of free roam with MangoHud on screen (run 460: 32.2 fps
average, 1% low 12.1, over 330 s; the town reached from a save another player shared):
https://rumble.com/v7j7a5a-victory-on-linux-rx-7900-gre-free-roam-4k-from-1440p-fsr-4-quality-32-fps.html

What was found under Wine, with the runs behind each figure, the switches and
what is still open: [docs/linux-wine.md](docs/linux-wine.md). In short:

- Wine's server walked its list of views at every map and unmap: the title's
  pages are shown with the host's `mmap` instead (`VICTORY_WINE_MAP`).
- Programs with loops of several back edges ran vkd3d-proton's dxil-spirv out
  of stack; they get one latch a loop (`VICTORY_SINGLE_LATCH`), and a pipeline
  whose making ends its worker is given up (`VICTORY_PIPELINE_WATCH`).
- Renderer patch 1 gave a black picture: amdgpu takes memory by address only as
  one anonymous mapping, so the title's graphics pages are shown as one
  (`VICTORY_PORT_HOME`).
- People other than the heroine had no face in every second or third run: a
  compute pass the title runs once was dropped while its pipeline was being
  made. Compute passes wait for theirs (`VICTORY_COMPUTE_WAIT_MS`), and the
  pipeline library is kept under Wine as on Windows (`VICTORY_LIBRARY_NULL`).
- The waits around the layer's own clamps of indirect arguments emptied the
  card under RADV; they name what they wait for (`VICTORY_CLAMP_SYNC`).

Not looked at: any scene but the first, play, ray tracing, other cards and
drivers.

## What is different here

In short; the reasons and the measurements are in [docs/findings.md](docs/findings.md).

- **List calls are written down, not carried out, on the title's threads**
  (`VICTORY_THIN`): eight threads of ours translate them.
- **Submissions are prepared by a thread of ours and joined**
  (`VICTORY_ASYNC_SUBMIT`, `VICTORY_JOIN_PARTS`), with what can be spread over
  threads spread: refreshes, compares (AVX2), descriptor records, landings.
- **What shaders wrote comes back beside the write guards**, by the dwords that
  changed, on a thread of its own (`VICTORY_RELAY`, `VICTORY_LAND`).
- **Buffer fills that need bytes still on the card are done on the card**
  (`VICTORY_CARD_STEPS`) instead of waiting for it.
- **The title's writes are caught more cheaply**: one view opened at a fault,
  blocks that rest, places in the title's code that look before they write.
- **Textures go up on a copy queue of their own** and a slot shows one only after
  its upload ran, which also ended a device loss that came every 15 minutes or so.
- **Boats float**: textures that shaders write and the title's CPU reads go back
  to title memory (from fxceless and Geckomacabre, on by default here).
- **Frame record and replay** with per-pass times and shader variants compared
  turn by turn ([docs/replay.md](docs/replay.md)).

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
