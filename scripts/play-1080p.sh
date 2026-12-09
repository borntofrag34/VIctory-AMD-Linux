#!/bin/bash
# The script launcher (scripts/launcher.sh is the same in a window that asks for the choices).
# The title under Wine, straight into the game: Enter pressed past the title screen (--start:
# from second 12, the world half a minute after the launch),
# the title rendering at 1920x1080, and the settings measured fastest on an RX 7900 GRE with a
# picture that is there (docs/linux-wine.md, "Above the title's 30 frames a second": 27 to 28 ms
# a frame, 36 frames a second, in the first scene, where play.sh alone has 40 ms and 25):
#   VICTORY_OUTPUT=1920x1080          the title renders to that size itself
#   VICTORY_PORT_CONSTANTS=1          renderer patch 1: the title's constants heap read by the
#   VICTORY_PORT_DESCRIPTORS=1        card where the title writes it; patches 2 and 5 (6 and 7
#   VICTORY_PORT_CBV=1                gain nothing under Wine)
#   VICTORY_FRAME_INTERVAL_MS=16.667  the title let above its 30 frames a second
#   VICTORY_FRAME_INTERVAL_DRAWS=500  ... in the world only: the opening animation and videos tick
#                                     at the title's own 30 (at 60, a frame in fourteen came twice)
#   VICTORY_CARD_BUFFERS_MIN_KB=64    every title buffer's copy in the card's memory (4 MiB and
#                                     more by default on a 16 GB card): 13.2 GiB of it in use
#   VICTORY_JOIN_PARTS_DRAWS=500      a frame's submissions joined (play.sh's VICTORY_JOIN_PARTS=8)
#                                     only after a frame of 500 draws or more: in the world,
#                                     where it gains 3 ms, and not in the intro videos, whose
#                                     frames come three new and then the same three again joined
#   VICTORY_WC_NO_BACK=1              what shaders write into title memory asked for as write-
#                                     combined stays on the card (4 ms a frame less on this
#                                     branch, runs 130 and 131, both keeping frames)
#   VICTORY_CARD_TOUCHED=1            a submission asks only the copies in the card's memory
#                                     that changed, not all 3,450 of them: 1.3 ms less of the
#                                     submitting thread's work a frame (run 124)
#   VICTORY_WINDOWS_BAR_MB=4096       windows outside buffers in the card's memory, written by the
#                                     CPU through the bus (no copy to send, no list of changes):
#                                     28.2 ms a frame against 31.6, the submitting thread 16.9
#                                     against 21.5 (runs 237-240, the prison; after zocram4cc)
#   VICTORY_AMBIENT_SPECULAR=1        reflections whose rays find nothing (no ray tracing) take
#                                     the room's light along the reflected direction instead of
#                                     the sky's: eyes and glasses no longer glow white indoors
#                                     (runs 243-246; after trustno1-coder/VIctory-NVIDIA 2db59d4)
#   VICTORY_AMBIENT_ONCE=1            the light stand-in is one bounce of the title's own light,
#                                     not fed back its own: rooms and pale or lamp-lit surfaces
#                                     no longer blow out to white (runs 253-256; after
#                                     trustno1-coder/VIctory-NVIDIA 8cf0a75)
#   VICTORY_UI_PLANE_720=1            the interface on a plane of its own at 3840x2160 over the
#                                     scene at 1920x1080 (the fork's pull request 28): at the
#                                     title's single plane it kept its 4K pixel size, hints and
#                                     subtitles twice too large. Frame the same (runs 216-219).
#                                     With VICTORY_OUTPUT=2560x1440 as a KEY=VALUE (a 1440p
#                                     screen) it holds too: the same plane over a 2560x1440
#                                     scene, where the interface was one and a half times too
#                                     large (log play-1440p-dp2-ui, 2026-12-08)
#   VICTORY_SKIP_BINK=intro           the startup logos and intro movies are skipped (UwUCammie,
#                                     pull request 40); movies in the world, and menus, play.
#                                     VICTORY_SKIP_BINK=0 on the command line: they play again
#   VICTORY_ASK_ONE_WAVE=1            a submission's write-watch askings in one parallel wave
#   VICTORY_SWEEP_ASYNC=1             the periodic sweep on a thread of its own (zocram4cc 4d590bd
#                                     and afc5840): neutral in town here (run 281), kept on
#   (not VICTORY_NAN_SCRUB=1, VIctory-NVIDIA dbe0895, on here from 83bfcaa7c to this: it zeroed
#   every image store that looked like NaN or infinity, but a shader does not know its view's
#   format, and 0xffffffff written into an R32_UINT mask is such a pattern: black grainy stains
#   on skin, car doors and a pick-up's tailgate in the boat save, run 637's replay; no gain of
#   it was ever measured here. VICTORY_NAN_SCRUB=1 as a KEY=VALUE brings it back.)
#   VICTORY_AMBIENT_SPECULAR_BOUND=1  the reflections stand-in also where the miss program has
#                                     no depth of the picture (VIctory-NVIDIA 88e34a4): skin,
#                                     glasses and eyes no longer mirror the sky there; about 3 %
#                                     a draw in town (run 281)
#   VICTORY_AMBIENT_SPECULAR_ALPHA=1  the stand-in for the alpha layer too (glass, lenses):
#                                     in Lucia's interview a glass object behind her glowed
#                                     white in a dark room, gone with it (run 610, by turns)
#   VICTORY_KILL_CONTINUE=1           a pixel program's kill is a discard and every lane goes on
#                                     down the other side (lobomfz/VIctory-xmem 3a05601): what a
#                                     quad reads from a killed lane is then a value it computed.
#                                     1,149 programs change, 33 of them in our runs (masks,
#                                     water, resolves, hair), 195 refused as before; picture and
#                                     card time the same on seven replayed frames, the frame
#                                     the same in the boat save (runs 671-672, issue #67).
#                                     VICTORY_KILL_CONTINUE=0 as a KEY=VALUE: as before
#   VICTORY_ALIAS_SHARE=1             the R9G9B9E5 textures the title places over the R32 HDR
#                                     light textures shaders write share their host copy (made
#                                     castable) instead of a copy through a buffer at each use:
#                                     59 pairs, none copied; town -2.3 ± 0.3 ms a frame fitted on
#                                     draws over eight runs, picture the same in town and in the
#                                     boat save (runs 673-681, issue #96; Darner ee4bfd2b).
#                                     VICTORY_ALIAS_SHARE=0 as a KEY=VALUE: as before
#   VICTORY_AMBIENT_ALPHA=1           the light volume of particles, smoke and dust (the title's
#                                     CS_SpatialFilterAlpha, no rays here) bounded to the light
#                                     around, as the air's: a pale veil over the interview room
#                                     and haze in a car at night gone, outdoors the same (runs
#                                     688-690, issue #99; lobomfz/VIctory-xmem PR 186).
#                                     VICTORY_AMBIENT_ALPHA=0 as a KEY=VALUE: as before
#   VICTORY_DIRECT_PROTECT=1          the guards make title pages shown with the host's mmap
#                                     read-only and writable again with the host's own mprotect,
#                                     not VirtualProtect through Wine's lock of all memory (after
#                                     LloydNicholson/VIctory-Linux e8bf2982): 99.5 % of the changes;
#                                     town -0.77 ± 0.48 ms a frame on draws over four runs, about
#                                     1 ms less changing protections, pictures the same (runs
#                                     691-696, issue #59). VICTORY_DIRECT_PROTECT=0: as before
#   VICTORY_GUARD_SPIN=200            a thread that finds the guards' lock taken tries it again,
#                                     awake, for up to 200 us before it sleeps on it: waiting for
#                                     the guards 19.5 -> 12.0 ms a frame on all threads, the frame
#                                     -0.08 ± 0.61 ms (run 697, A/B, issue #59). =0: as before
#   VICTORY_WRITE_SITES=auto          the retail build's two stores of its "drawn this frame" flags
#                                     look at the byte first and leave it if it would not change
#                                     (after TrustNo1-Coder/Darner 5f72767b): guard faults 310 ->
#                                     145 a frame in town, waiting for the guards 14 -> 5 ms, the
#                                     frame -1.73 ± 0.40 ms on draws (runs 698-701), same pictures
#                                     (703). Unset: as before; =<file>: places read from (and learnt
#                                     into) that file, outside the tree
#   VICTORY_PRESENT_RELEASE=2         the title's present goes once the present ahead has at most two
#                                     submissions left to send (Androtim/MiniVI 405926d6): town, the
#                                     slowest tenth of frames +0.3 to +1.7 fps, the median -0.2 to
#                                     -0.9 fps (runs 716-717, 720-721); boat, the median +2.6 and
#                                     +3.7 fps (722-723). Unset: as before (issue #60)
#   VICTORY_DSTORAGE_LIBDEFLATE=1     DirectStorage's zlib streams inflated by libdeflate in one call
#                                     (kroeeee-eeee/RDNA-proton-line 560437d): 779 against 603 MB/s
#                                     a thread, about a fifth less of the workers' time; the frame
#                                     the same in two town drives (A/B, runs 772-773, issue #105).
#                                     =0: zlib-rs as before
#   VICTORY_TEXTURE_ROOM_PERCENT=97   new textures picked by index made up to 97 % of the card's
#                                     budget, not 90: the boat save's pool scene stood at 13.8-
#                                     13.9 GB of 15.35, just past the line, and every new texture
#                                     was refused there (a skin's 64x128 texture left null: the
#                                     blonde and the man in the pool black, the house walls
#                                     black, for 3 to 6 frames after each cut; runs 622-626);
#                                     at 97 none refused, all three gone at 60 and 30 fps (runs
#                                     628-629), the card's memory in use the same (13.9 GB)
#   FSR 4 `native`                    when AMD's signed amd_fidelityfx_upscaler_dx12.dll is found
#                                     (FIDELITYFX_DIR, default ~/.local/share/victory/fidelityfx:
#                                     a copy of the DLL from any game that ships FSR 4, here
#                                     Cyberpunk 2077's 4.1.1.2740; not found, a line says so):
#                                     the title's picture made at 1920x1080 and run through PC FSR
#                                     4.1.2 (FSR4_LIBRARY, default ~/.local/share/victory/
#                                     amdxcffx64.dll, from AMD's driver: docs/linux-wine.md;
#                                     without it Proton's 4.1.1) as anti-aliasing, in place of the title's own upscale
#                                     from 1280x720. Sharp where the title's is soft, for 0 to 2 ms
#                                     a frame here (runs 137 to 145): the card has room to spare,
#                                     the submitting thread sets the pace. FIDELITYFX_DIR=none
#                                     keeps the title's upscaler.
#   VICTORY_TEXTURE_HASH_EVERY=64     a guarded texture hashed every 64th frame instead of every
#                                     8th (the fork's pull request 64): neutral in town (runs
#                                     374-375), where texture refreshes cost 4 ms over all threads;
#                                     a write through another view is seen up to 64 frames later
#   VICTORY_CLAMP_SCAN=1              a batched argument clamp is one group with a prefix sum
#                                     (the fork's pull request 94, ReVIctory a2da39a3): town
#                                     -0.49 and -0.32 ms a frame at the same draws (runs 522-523),
#                                     the same records refused (0); VICTORY_CLAMP_SCAN=0 as before
#   VICTORY_UNCLAMPED=1               the indirect executions read the title's own records, with a
#                                     wait where a batched clamp's pass stood (issue 111): the car
#                                     park 53.3 -> 55.0 fps by turns (run 944), the slow tenth of
#                                     the frames as before. It gives up the bound on a record
#                                     (the clamp changes none at the boat, runs 998-999). Out from
#                                     08:10 to 09:55 of 2026-12-06 for stray shadows at the boat
#                                     that the clamped runs have too, as the films of the day
#                                     before (the flashing triangle on the boat;
#                                     docs/series-x-s.md): on again at Carlos's word.
#                                     VICTORY_UNCLAMPED=0 clamps
#   VICTORY_SHADOW_CASCADES=2         the title's own detail settings (xmem PR 211, issue #112):
#   VICTORY_LOD_SCALE=0.35            2 sun shadow cascades of 4, 1280 px shadow maps, detailed
#   VICTORY_LOW_SHADOWS=low           models to 382 m (1,000), small objects culled sooner (2.5,
#   VICTORY_SMALL_CULL=2.5            the title's 1.0): draws 6,720 -> 5,320 at the car park,
#                                     58 -> 64 fps, p90 low 51 -> 57 (runs 1051-1056); Carlos
#                                     drove with it (runs 1058-1067) and picked it. Each =0 or
#                                     off as a KEY=VALUE: the title's own
#   VICTORY_KEEP_FREED=0              host copies of title memory nothing uses any more are given
#                                     back after 10 s, not kept five minutes: kept, they grew to
#                                     12-15 GB of the PC's memory lent to the card's driver in
#                                     the boat save at a 4K output, and at the pool the kernel
#                                     swapped the game out in 2 runs of 4 (pool 12 fps, p90 low
#                                     6; 22-24 otherwise). Given back: 5 GB at the end, no swap,
#                                     pool 23.5-24.2 fps in 4 runs of 4 (docs/linux-wine.md,
#                                     "Idle copies given back"). The keeping guards against a
#                                     shader reading memory given back (two lost devices on
#                                     Windows, 2026-11-25): none here in the runs made, see there
#                                     for what was run. VICTORY_KEEP_FREED=1 as a KEY=VALUE: kept
#   VICTORY_PLACED_ORDER=1            a copy the card does at its place in a list no longer makes
#                                     the whole submission wait for every flight in the air: what
#                                     is done on the card in front of the lists is let through by
#                                     the order, the submission is cut behind the copy's list, and
#                                     the constant buffers of the copy's own list read the copy's
#                                     destination on the card (VICTORY_CONSTANTS_FROM_COPY, on
#                                     with it; issue #131). Boat save, by turns, runs
#                                     cmp-i131-h1/h2: at 1920x1080 interview 88.2 -> 91.6 fps
#                                     (p90 low 75.9 -> 85.6), boat 52.3 -> 54.4, cafe 64.9 ->
#                                     66.9, pool 32.8 -> 31.3 (in its noise); at 3840x2160
#                                     interview 45.6 -> 47.5, boat 33.4 -> 35.9, pool 23.6 ->
#                                     23.4. With the title's own detail at 3840x2160 the pool
#                                     loses (23.0 -> 20.9, runs cmp-i131-w1-w3). =0 as a
#                                     KEY=VALUE: as before
#   VICTORY_FETCH_IN_FLIGHT=1         the pieces of the card's copies that shaders wrote come down
#                                     with the flight that wrote them (its compare list copies
#                                     those a compare flagged lately into the PC's memory), not by
#                                     a fetch of the landing's on the copy queue, of which about
#                                     one a frame waited for every draw sent before it (issue
#                                     #131). Boat save, by turns: at 3840x2160 (runs cmp-i131-g1
#                                     to g3) cafe 40.2 -> 40.7 fps (p90 low 32.5 -> 35.3), boat
#                                     36.5 -> 38.0 (30.8 -> 33.9), pool 23.6 -> 24.6, interview
#                                     49.1 -> 49.1; at 1920x1080 with the title's own detail (runs
#                                     cmp-i131-j1, j2) pool 30.9 -> 33.7 (22.8 -> 24.3), cafe
#                                     65.1 -> 66.1 (48.2 -> 51.4), boat's p90 low 45.1 -> 49.7.
#                                     =2: every piece, no faster. =0 as a KEY=VALUE: as before
#   VICTORY_REMAP_WAITS_WRITERS=1     a page remap of the title's (CopyPageMappings) waits for a
#                                     landing under way only if what is being landed writes the
#                                     pages remapped, no longer for every landing: its long calls
#                                     at the pool, 16 to 25 ms, were each the wait for one landing
#                                     fetching pieces on the card's copy queue (issue #131). Boat
#                                     save at 3840x2160, by turns, four runs a side (runs
#                                     cmp-i131b-t1 to t4): pool 24.1 -> 25.7 fps (p90 low 18.0 ->
#                                     19.7; every run with it above every run without), cafe
#                                     40.7 -> 40.8, interview 49.2 -> 49.2, boat 37.3 -> 37.2;
#                                     textures found changed after their upload: as many (640 to
#                                     883 a run without, 640 to 1046 with); filmed pair
#                                     cmp-i131b-f2: the same pictures. =0 as a KEY=VALUE: as
#                                     before
#   VICTORY_LIST_BY_SIZE=1            host lists taken again by the size of what they recorded
#                                     (issue #131), for the system's RADV: the driver's command
#                                     buffer behind a host list starts at 80 KiB and doubles when
#                                     a recording overflows it, its reset frees all but the last
#                                     piece, and on amdgpu each piece freed is an unmap every
#                                     later submission waits behind. A large recording (20 of 205
#                                     a frame at the pool) fell on any of 2,000 host lists and
#                                     each grew in its turn. Now a recording that closes in one
#                                     piece of under 1,024 words (nine in ten, size known) takes
#                                     a small idle host list, one handed over in pieces takes the
#                                     largest, and our lists hold no spare host list between two
#                                     recordings. Boat save at 3840x2160, by turns. Pieces left
#                                     by resets in a run (counted by the patched driver, runs
#                                     cmp-i131-s8-c2, k1, k2): 3,072 -> under 1,024. System's
#                                     RADV, four runs a side (runs cmp-i131-s8-j1 to j4): pool
#                                     24.7 -> 28.4 fps (p90 low 19.2 -> 22.3; every run with it
#                                     above every run without), cafe 40.6 -> 41.3 (34.8 -> 37.5),
#                                     boat 37.2 -> 38.5 (32.6 -> 35.2), interview 49.0 -> 49.2.
#                                     Patched RADV, three runs a side: the same within the spread
#                                     (pool 29.4 -> 30.0, cafe 41.7 -> 41.9, boat 38.7 -> 38.4).
#                                     Filmed pair cmp-i131-s8-f1: the same pictures. =0 as a
#                                     KEY=VALUE: as before; =2: our lists hold no spare host
#                                     list, but host lists are taken in the order they came back
#                                     (3,072 pieces as before: it is the sizes that act)
#   VICTORY_NORT_PRUNE=1              three of the title's ray-tracing passes that find nothing
#                                     with RT off left out (screen probes', reflections' bin
#                                     loops, tiled local lights' gather; ReVIctory #288, issue
#                                     #120): café of the boat save 63.2 -> 67.1 fps, p90 low
#                                     46.2 -> 49.8 (runs 1272-1277), pool and boat in the noise;
#                                     the shade a little darker at the car park (about 2 of 56 of
#                                     255), Carlos took it. Skipped by itself with RT on (=2: the
#                                     radiance cache's too, darker, no more fps). =0 as a
#                                     KEY=VALUE: the title as it is
#   VICTORY_KBM_GTA=1                 keyboard and mouse as on PC: a left click in the window
#   VICTORY_MOUSE_CAMERA=direct       captures the mouse (F2 or Esc lets it go), the camera
#                                     turned 1:1 by it, larp's Classic PC keys (or
#                                     %LOCALAPPDATA%\victory\controls.ini), keyboard driving,
#                                     the mouse on the world map, walk on G; tried by hand
#                                     2026-12-08 (pull requests 122, 125, 126, 133). =0 as a
#                                     KEY=VALUE: the fixed stand-in pad as before
#   VICTORY_PROMPTS=keyboard          the title's button prompts show those keys, even when a
#                                     host pad (Sunshine's) answers at start (pull request 132)
#   VICTORY_CHEATS=1                  story-mode cheats on Ctrl+Alt+digit, free camera on
#                                     Ctrl+Alt+Shift+2 (pull requests 124, 129; the keys in
#                                     docs/linux-wine.md); nothing happens until a chord is
#                                     pressed. =0 as a KEY=VALUE: nothing hooked
# mimalloc is not a setting but a build feature, on by default since pull request 64 (about
# 1 ms a frame less in town, 0.6 GB more memory, runs 374-375): VICTORY_ALLOCATOR=system as a
# KEY=VALUE gives our code the process heap back in the same victory.exe.
# The light is play.sh's (VICTORY_AMBIENT=0.8, an estimate from what is on screen);
# VICTORY_AMBIENT=constant:0.08 as a KEY=VALUE gives the same faint light everywhere instead,
# by which people away from lamps can be made out at night.
#   scripts/play-1080p.sh [play.sh options] [KEY=VALUE ...]
#   scripts/play-1080p.sh --lab [...]   the PortWatch Lab's settings (docs/lab.md): a 3840x2160
#                                       output drawn at 2560x1440, FSR on quality, and --lab-hud;
#                                       stops if no FSR DLL is found. Was scripts/play-lab.sh
#   scripts/play-1080p.sh --lab-hud [...]  MangoHud's counter at the Lab's fields, whatever the
#                                       size (LAB_LOG=1: its frame-time log from 60 s,
#                                       LAB_LOG_SECONDS long, into LAB_LOG_DIR)
#   scripts/play-1080p.sh --dry-run [...]  nothing run: the settings and the command (play.sh)
# A KEY=VALUE given here wins over these (VICTORY_PORT_CONSTANTS=0, VICTORY_WC_NO_BACK=0 ...).
# VICTORY_PORT_CBV=1 has shaders of its own in the cache: the first launch with it translates
# them as it goes and stutters, unless they were made ahead
# (warm-set.sh VICTORY_PORT_CBV=1, two minutes: docs/linux-wine.md, Tools).
# --warm: no run; every pipeline the title created in earlier runs is made ahead with this
# line's settings, a running count in the terminal (play.sh, --warm; WARM_ARGS="--used": only
# those earlier runs drew with).
# GAME_EXE: the title's executable (default ~/Games/GTA6/game_scarlett_master.exe).
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
exe="${GAME_EXE:-$HOME/Games/GTA6/game_scarlett_master.exe}"

# play.sh takes its options before the executable and the settings after it.
options=() settings=() series_s=0 lab=0 lab_hud=0 dry=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --wine) options+=("$1" "${2:-}"); shift ;;
        --series-s) options+=("$1"); series_s=1 ;;
        --lab) lab=1 lab_hud=1 ;;
        --lab-hud) lab_hud=1 ;;
        --dry-run) options+=("$1"); dry=1 ;;
        --*) options+=("$1") ;;
        *) settings+=("$1") ;;
    esac
    shift
done

# A RADV of our own when scripts/build-radv-keep-chunks.sh built one (issue #131): the system's
# driver with one patch, RADV_KEEP_IB_CHUNKS=1, which keeps the chunks a command stream leaves at
# its reset; destroyed, each is an unmap that amdgpu makes wait for the jobs in flight, with
# every later submission of the process behind it. Boat save at 3840x2160 from 2560x1440, by
# turns, the same library on both sides (runs cmp-i131-ib3, ib4): pool 23.7 -> 29.1 fps (p90
# low 18.1 -> 22.9), cafe 40.8 -> 42.0 (35.0 -> 39.6). Since VICTORY_LIST_BY_SIZE=1 (above) the
# system's driver has most of that by itself (pool 28.4 against 30.0 with this library, runs
# cmp-i131-s8-j1 to j4 and k1, k2). VICTORY_RADV_KEEP_CHUNKS=0, in the
# environment or as a KEY=VALUE: the system's driver; a VK_ICD_FILENAMES or VK_DRIVER_FILES
# named either way is left alone.
# --lab: the Lab's 4K from 1440p (a KEY=VALUE after it still wins), and MangoHud's counter with the
# fields the Lab's report reads (fps, frame time, card, memory); MangoHud's own file left alone.
if [[ $lab == 1 ]]; then
    settings=(VICTORY_OUTPUT=3840x2160 VICTORY_FSR_4K=quality VICTORY_UI_PLANE_720=0 "${settings[@]}")
fi
if [[ $lab_hud == 1 ]]; then
    mango="fps,frametime,frame_timing,gpu_stats,vram,ram,procmem,cpu_stats,fps_limit=0,position=top-left,font_size=24"
    if [[ "${LAB_LOG:-0}" == 1 ]]; then
        logdir="${LAB_LOG_DIR:-$HOME/Games/victory-logs/lab}"
        [[ $dry == 1 ]] || mkdir -p "$logdir"
        mango+=",output_folder=$logdir,autostart_log=${LAB_LOG_FROM:-60},log_duration=${LAB_LOG_SECONDS:-600},log_interval=0"
        echo "MangoHud frame-time log into $logdir from ${LAB_LOG_FROM:-60} s, ${LAB_LOG_SECONDS:-600} s long (scripts/lab-frametimes.sh: the Lab's CSV)"
    fi
    export MANGOHUD_CONFIG="$mango"
fi

radv="${VICTORY_RADV_DIR:-$HOME/.local/share/victory/radv-keep-chunks}/install/share/vulkan/icd.d/radeon_icd.x86_64.json"
keep="${VICTORY_RADV_KEEP_CHUNKS:-1}" named="${VK_ICD_FILENAMES:-}${VK_DRIVER_FILES:-}"
for kv in "${settings[@]}"; do
    case "$kv" in
        VICTORY_RADV_KEEP_CHUNKS=*) keep="${kv#*=}" ;;
        VK_ICD_FILENAMES=*|VK_DRIVER_FILES=*) named="${kv#*=}" ;;
    esac
done
if [[ "$keep" != 0 && -f "$radv" && -z "$named" ]]; then
    export VK_ICD_FILENAMES="$radv" RADV_KEEP_IB_CHUNKS="${RADV_KEEP_IB_CHUNKS:-1}"
    echo "RADV of scripts/build-radv-keep-chunks.sh: command-stream chunks kept (VICTORY_RADV_KEEP_CHUNKS=0: the system's driver)"
fi

fsr=() size=(VICTORY_OUTPUT=1920x1080 VICTORY_UI_PLANE_720=1)
# --series-s: the Series S profile, which puts out 1080p itself (drawn at 1280x720, the
# title's FidelityFX, two planes): no FSR 4 (it needs Series X), no VICTORY_OUTPUT and no
# VICTORY_UI_PLANE_720; every other setting as in Series X.
if [[ $series_s == 1 ]]; then
    FIDELITYFX_DIR=none size=()
    echo "Series S: the title's FidelityFX from 1280x720, no FSR 4"
fi
# A folder of our own, not a game's: the Steam folder this pointed at was uninstalled one day
# and the script went back to the title's upscaler without a word.
# Since 2026-12-08 the folder of AMD's FidelityFX SDK 2.4.0 DLLs (upscaler and loader, from its
# signedbin: FSR 3.1.6 offered; frame generation's beside them); the older folder
# (~/.local/share/victory/fidelityfx, FSR 3.1.5) stays for the measured runs that name it.
fx="${FIDELITYFX_DIR:-$HOME/.local/share/victory/fidelityfx-sdk240}"
if [[ $lab == 1 && ( "$fx" == none || ! -f "$fx/amd_fidelityfx_upscaler_dx12.dll" ) ]]; then
    echo "--lab: no amd_fidelityfx_upscaler_dx12.dll in $fx: the Lab's settings need FSR on quality" >&2
    exit 1
fi
# FSR 4.1.2: AMD's amdxcffx64.dll of a recent driver (26.11.2: 2.4.0.4541), put beside
# victory.exe, where Proton's amdxc64.dll looks first; without it the prefix's own (Proton
# Experimental's, 4.1.1 with its INT8 path for RDNA 3) and VICTORY_FSR_VERSION=4.1.1.
lib="${FSR4_LIBRARY:-$HOME/.local/share/victory/amdxcffx64.dll}"
# What a KEY=VALUE asks of FSR (VICTORY_FSR_4K=quality, VICTORY_FSR_VERSION=3.1.5 ...), for the line said.
# Balanced unless the line names another: at the boat a black triangle flashes on the boat and
# throws a patch on the men's faces with quality (17 films of 18) and with balanced never (7 of
# 7; runs 1010-1015 by turns: 17, 2, 22 frames of the title shot against 0, 0, 0, and about 2 fps
# more; docs/series-x-s.md). Native, the default until 2026-12-06, is not filmed.
preset=balanced version=
for kv in "${settings[@]}"; do
    case "$kv" in
        VICTORY_FSR_4K=*) preset="${kv#*=}" ;;
        VICTORY_FSR_VERSION=*) version="${kv#*=}" ;;
    esac
done
if [[ "$fx" != none && -f "$fx/amd_fidelityfx_upscaler_dx12.dll" ]]; then
    p="$(realpath -m "$fx")"
    fsr=(VICTORY_FIDELITYFX_DIR="Z:${p//\//\\}" VICTORY_FSR_4K=balanced)
    # FSR 3.1.6 unless the line names a version: the SDK 2.4.0 upscaler DLL in that folder
    # (4.1.1, 3.1.6, 2.3.4 offered), as Carlos asked on 2026-12-08; the driver's "4.1.2" cost
    # what FSR 3 costs on the GRE anyway. VICTORY_FSR_VERSION=4.1.2 (driver) or 4.1.1 (Proton's
    # INT8) as a KEY=VALUE for FSR 4.
    if [[ -z "$version" ]]; then version=3.1.6; fsr+=(VICTORY_FSR_VERSION=3.1.6); fi
    if [[ $dry == 1 ]]; then
        :   # nothing copied or removed
    elif [[ -f "$lib" ]]; then
        for dir in "$here"/../target/x86_64-pc-windows-msvc/*/; do
            [[ -f "$dir/victory.exe" ]] && ! cmp -s "$lib" "$dir/amdxcffx64.dll" && cp "$lib" "$dir/amdxcffx64.dll" || true
        done
    else
        for dir in "$here"/../target/x86_64-pc-windows-msvc/*/; do rm -f "$dir/amdxcffx64.dll" || true; done
    fi
    if [[ -f "$lib" ]]; then
        echo "FSR ${version:-4.1.2} $preset from $fx and $lib (FIDELITYFX_DIR=none: the title's upscaler)"
    else
        echo "FSR ${version:-4.1.1} $preset from $fx, Proton's (no $lib; FIDELITYFX_DIR=none: the title's upscaler)"
    fi
elif [[ "$fx" != none ]]; then
    echo "no amd_fidelityfx_upscaler_dx12.dll in $fx: the title's own upscaler from 1280x720 (copy the DLL there from a game that ships FSR 4, or name its folder in FIDELITYFX_DIR)" >&2
fi

exec "$here/play.sh" --start "${options[@]}" "$exe" \
    "${size[@]}" \
    VICTORY_PORT_CONSTANTS=1 VICTORY_PORT_DESCRIPTORS=1 VICTORY_PORT_CBV=1 \
    VICTORY_FRAME_INTERVAL_MS=16.667 VICTORY_FRAME_INTERVAL_DRAWS=500 VICTORY_CARD_BUFFERS_MIN_KB=64 \
    VICTORY_JOIN_PARTS_DRAWS=500 VICTORY_WC_NO_BACK=1 VICTORY_CARD_TOUCHED=1 VICTORY_WINDOWS_BAR_MB=4096 VICTORY_AMBIENT_SPECULAR=1 VICTORY_AMBIENT_ONCE=1 \
    VICTORY_ASK_ONE_WAVE=1 VICTORY_SWEEP_ASYNC=1 VICTORY_AMBIENT_SPECULAR_BOUND=1 VICTORY_AMBIENT_SPECULAR_ALPHA=1 VICTORY_SKIP_BINK=intro \
    VICTORY_TEXTURE_HASH_EVERY=64 VICTORY_CLAMP_SCAN=1 VICTORY_UNCLAMPED=1 VICTORY_TEXTURE_ROOM_PERCENT=97 VICTORY_KILL_CONTINUE=1 VICTORY_ALIAS_SHARE=1 VICTORY_AMBIENT_ALPHA=1 VICTORY_DIRECT_PROTECT=1 VICTORY_GUARD_SPIN=200 VICTORY_WRITE_SITES=auto VICTORY_PRESENT_RELEASE=2 VICTORY_DSTORAGE_LIBDEFLATE=1 \
    VICTORY_SHADOW_CASCADES=2 VICTORY_LOD_SCALE=0.35 VICTORY_LOW_SHADOWS=low VICTORY_SMALL_CULL=2.5 VICTORY_KEEP_FREED=0 VICTORY_NORT_PRUNE=1 VICTORY_PLACED_ORDER=1 VICTORY_FETCH_IN_FLIGHT=1 VICTORY_REMAP_WAITS_WRITERS=1 VICTORY_LIST_BY_SIZE=1 \
    VICTORY_KBM_GTA=1 VICTORY_MOUSE_CAMERA=direct VICTORY_PROMPTS=keyboard VICTORY_CHEATS=1 \
    "${fsr[@]}" "${settings[@]}"
