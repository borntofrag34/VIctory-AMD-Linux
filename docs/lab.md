# PortWatch Lab settings (`scripts/play-1080p.sh --lab`)

Moved here from the README on 2026-12-07.

The [PortWatch Lab](https://portwatch-vi.xyz/lab/) compares builds at one setting:
a 3840x2160 output rendered at 2560x1440 and upscaled (FSR on Quality), no frame
generation. `scripts/play-1080p.sh --lab` (until 2026-12-09 `scripts/play-lab.sh`, which
still runs it; in `scripts/launcher.sh`: "4K" and "Compteur détaillé du Lab") is `play-1080p.sh` at that setting, with
MangoHud's counter on screen. The title puts out 3840x2160 itself (the log says
`render=[2560, 1440] output=[3840, 2160]` at FSR's first dispatch); on a smaller
monitor the window shows it shrunk, as the driver's supersampling would. No
gamescope is needed (and one try in a nested gamescope under GNOME ended the
desktop session).

```sh
VICTORY_SCREEN=HDMI-1 scripts/play-1080p.sh --lab      # GAME_EXE=<executable>
LAB_LOG=1 scripts/play-1080p.sh --lab                          # also a MangoHud frame-time log from 60 s, 10 minutes long
scripts/lab-frametimes.sh ~/Games/victory-logs/lab/<log>.csv   # that log as the CSV the report form reads
scripts/play-1080p.sh --lab VICTORY_CAPTURE='Z:\home\<you>\caps' VICTORY_CAPTURE_FULL=1 VICTORY_CAPTURE_FPS=1   # 4K PNGs with a counter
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
