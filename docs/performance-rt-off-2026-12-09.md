# Performance with ray tracing off (2026-12-09)

These are the README's figures of 2026-12-09, kept here as they were when ray tracing was still
off by default (it has been on since 2026-12-11, 0.2.0; the README has today's figures). Built
from the 0.1.0 release; `VICTORY_HWRT=0` gives this path today. No run with ray tracing off has
been made since 2026-12-14.

One PC: Radeon RX 7900 GRE 16 GB, Ryzen 9 9900X, 46 GB RAM, CachyOS (kernel 7.3.7), Mesa
26.3.1, Proton Experimental. Series X profile, ray tracing off (`VICTORY_HWRT=0` today), from `scripts/play-1080p.sh`
with the frame limit lifted, on the patched RADV that `scripts/build-radv-keep-chunks.sh`
builds (the script uses it when it is there, see the README's "Run it on Linux"; the system's driver is
compared further down). "Card busy" is the share of the time the card spends on the game's
frames: at 100 % the card is what limits the frame rate, below it our processor side is.

A 1920x1080 picture (the script as it is):

| Scene | Average | p90 low | Worst second | Card busy |
|---|---|---|---|---|
| Café and police cutscene | **74 fps** | 62 | 59 | 96 % |
| Lucia's interview (cutscene) | **101 fps** | 93 | 62 | 100 % |
| The pool (a crowded outdoor shot) | **43 fps** | 31 | 32 | 82 % |
| Jason's boat (cutscene) | **61 fps** | 56 | 54 | 100 % |
| That whole run, 30 to 195 s | **81 fps** | 58 | 32 | |
| Free roam, standing in a town car park | **68 fps** | 63 | 66 | 100 % |

A 3840x2160 picture (`scripts/play-1080p.sh --lab`: drawn at 2560x1440, FSR 3.1.6 `quality`):

| Scene | Average | p90 low | Worst second | Card busy |
|---|---|---|---|---|
| Café and police cutscene | **42 fps** | 40 | 36 | 100 % |
| Lucia's interview (cutscene) | **49 fps** | 43 | 38 | 100 % |
| The pool (a crowded outdoor shot) | **30 fps** | 25 | 25 | 88 % |
| Jason's boat (cutscene) | **39 fps** | 35 | 34 | 100 % |
| That whole run, 30 to 195 s | **44 fps** | 36 | 25 | |

With FSR 3.1.6 `balanced` at that size (drawn at 2259x1271; what the launcher window's "Auto"
picks at 3840x2160, `VICTORY_FSR_4K=balanced` on the script's line), by turns against `quality`,
two runs a side (runs cmp-i131-fs1, fs2, 2026-12-09 afternoon): café 41 -> **47 fps** (p90 low
39 -> 44), interview 49 -> **56** (43 -> 50), pool 26 -> **32** (18 -> 25; the two `quality`
runs of that series read low), boat 39 -> **42** (35 -> 38).

"p90 low" is the frame rate of the slowest tenth of the frames. The cutscenes are the mean of
two runs of 215 s from our own save at each size, on the build of the 0.1.0 release (runs
cmp-i131-hd1-keep, hd2-keep and cmp-i131-rk1-keep, rk2-keep; they differ by 0.2 to 1.2 fps);
the car park is a save another player shared, standing with a step every few seconds (runs
cmp-i131-pk1-keep, pk2-keep). No new run was made for these tables: they are the patched
driver's side of the comparison below.

What is in these figures:

- **The script limits the title to 60 fps.** The tables are with
  `VICTORY_FRAME_INTERVAL_MS=8.333` (and MangoHud's own limit lifted,
  `MANGOHUD_CONFIG=read_cfg,fps_limit=0`); as launched, the interview and the café stop at 60.
- **The picture is upscaled**: at 1920x1080 it is drawn at 1129x635 and brought up by FSR 3.1.6
  (`balanced`).
- **The detail is reduced**: two shadow cascades, low shadows, nearer levels of detail, small
  objects culled (58 -> 64 fps in the car park), and three of the title's ray-tracing passes
  that find nothing with ray tracing off are left out.
- **The pool is the slow scene at both sizes**, and the card is not all that holds it there (82
  to 88 % busy; on the system's driver 87 % at 3840x2160, 79 % before
  `VICTORY_LIST_BY_SIZE`): 5,800 to 9,300 draws a frame, the title's
  render thread and the card waiting for each other in turn
  ([docs/linux-wine.md](linux-wine.md), issue #131).
- **The system's driver now has most of what the patched one gave; the patch is worth 1.5 fps
  more at the pool (2026-12-09 evening).** Most of what held the pool is below this project:
  the kernel makes every submission wait behind an unmap, and RADV unmaps a piece of a command
  buffer each time one has grown. A large recording used to fall on any of 2,000 host command
  lists, and each grew in its turn. Since `VICTORY_LIST_BY_SIZE=1` (on in the launchers) the
  large recordings go round among the few lists that have grown and the small ones stay on
  small lists: under 1,024 pieces freed in a run of the boat save for 3,072. The 3840x2160
  run above, by turns: the system's driver without and with it, four runs a side (runs
  cmp-i131-s8-j1 to j4), and the patched driver with it, three runs (runs cmp-i131-s8-c2, k1,
  k2):

  | Scene | System's RADV, before | System's RADV, now | Patched RADV, now |
  |---|---|---|---|
  | Café and police cutscene | 40.6 fps (p90 low 34.8) | **41.3** (37.5) | 41.9 (39.4) |
  | Lucia's interview | 49.0 (42.7) | 49.2 (42.9) | 49.4 (43.1) |
  | The pool | 24.7 (19.2) | **28.4** (22.3) | 30.0 (24.0) |
  | Jason's boat | 37.2 (32.6) | **38.5** (35.2) | 38.4 (35.1) |

  The patched driver itself reads the same with and without the switch. At 1920x1080 on the
  system's driver, one run a side only (runs cmp-i131-s8-h1-off, -size): pool 36.8 -> 41.3
  (p90 low 26.5 -> 28.7), boat 59.0 -> 61.3 (51.9 -> 56.8), café 69.6 -> 69.7 (55.3 -> 57.3),
  interview 93.9 -> 92.1 (72.9 -> 61.4, the machine was busy when that run began). Not
  measured with it: free roam, a long session.
- **What the patched driver gave before that (2026-12-09 morning).** The RADV that
  `scripts/build-radv-keep-chunks.sh` builds (one patch, see the README's "Run it on Linux") keeps the
  pieces instead of unmapping them. The 3840x2160 run above, the system's driver against it
  on the same build, without `VICTORY_LIST_BY_SIZE`, by turns, two runs a side (runs
  cmp-i131-rk1, rk2):

  | Scene | System's RADV | Patched RADV |
  |---|---|---|
  | Café and police cutscene | 40.7 fps (p90 low 35.2) | **42.0** (39.6) |
  | Lucia's interview | 49.3 (42.8) | 49.3 (42.9) |
  | The pool | 25.8 (20.1) | **30.5** (24.8) |
  | Jason's boat | 37.4 (32.8) | **38.7** (35.4) |

  At 1920x1080 (`scripts/play-1080p.sh`'s size), the same way (runs cmp-i131-hd1, hd2), and
  the car park of the free-roam save (one run against two, runs cmp-i131-pk1, pk2):

  | Scene | System's RADV | Patched RADV |
  |---|---|---|
  | Café and police cutscene | 71.2 fps (p90 low 56.2) | **74.5** (62.0) |
  | Lucia's interview | 100.4 (91.6) | 101.1 (93.1) |
  | The pool | 37.0 (26.7) | **42.6** (30.9) |
  | Jason's boat | 59.4 (52.4) | **61.2** (55.7) |
  | Standing in a town car park | 66.9 (62.7) | 68.2 (63.3) |

  The car park is the card's (100 % busy on both drivers): the patch changes nothing there.
  The tables at the top are the patched driver's columns of these two. Not measured with it:
  driving through town, a long session, another card.
- **Memory**: 11 to 13 GB of the card's 16 GB, about 16 GB of RAM for the process.
- **Not measured with these settings**: driving through town (about 30 fps driven on
  2026-12-04, before the detail was reduced), a long session, another card.

It was 2.3 fps in the first scene before this work, and about 30 when the game was first
played through its opening on 2026-11-28 ([docs/playability.md](playability.md)).

