#!/usr/bin/env python3
"""The launcher's window: the usual choices of scripts/play-1080p.sh, each with a line saying
what it does, then the chosen line written as a script and run.

Started by scripts/launcher.sh (GTK 4 and libadwaita, through PyGObject). The choices are kept in
~/.config/victory/launcher.json; the line that ran is kept in ~/.config/victory/last-launch.sh,
which runs again alone (`bash ~/.config/victory/last-launch.sh`, KEY=VALUE words after it win).
The game's output goes to ~/Games/victory-logs/launcher/, or to a terminal when asked.
`launcher.py --print` writes the script of the saved choices without opening a window.
"""

import datetime
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
HOME = Path.home()
PLAY = HERE / "play-1080p.sh"
CONFIG = Path(os.environ.get("XDG_CONFIG_HOME", HOME / ".config")) / "victory"
STATE = CONFIG / "launcher.json"
LAST = CONFIG / "last-launch.sh"
LOGS = HOME / "Games" / "victory-logs" / "launcher"
GAMES = HOME / "Games"
SHARE = HOME / ".local" / "share" / "victory"
FX_DIR = Path(os.environ.get("FIDELITYFX_DIR", SHARE / "fidelityfx-sdk240"))
DRIVER_FSR = Path(os.environ.get("FSR4_LIBRARY", SHARE / "amdxcffx64.dll"))
FRAMEGEN = FX_DIR / "amd_fidelityfx_framegeneration_dx12.dll"
RADV = Path(os.environ.get("VICTORY_RADV_DIR", SHARE / "radv-keep-chunks")) / \
    "install/share/vulkan/icd.d/radeon_icd.x86_64.json"
TARGET = REPO / "target" / "x86_64-pc-windows-msvc"
# Data folders of measured runs and comparisons are left out of the list of saves.
NOT_A_SAVE = re.compile(r"run\d|-i\d|cmp|p9|trial|town-[ab]$|integ|fsr\d|park-1440p|-nv")

# Each choice: (value, label, what it does). The first one is the default unless said.
RESOLUTIONS = [
    ("1080", "1080p", "1920 × 1080 : le réglage mesuré le plus rapide sur la 7900 GRE. L'interface garde "
     "sa taille."),
    ("1440", "1440p", "2560 × 1440, pour un écran 1440p : même réglage, l'interface à la bonne taille."),
    ("2160", "4K", "3840 × 2160, image calculée en 2259 × 1271 avec le FSR en Équilibré (Auto) : "
     "bien plus lourd (piscine ~32 fps, café ~47)."),
]
UPSCALERS = [
    ("fsr3", "FSR 3.1.6", "Par défaut. FSR 3.1.6 du SDK FidelityFX 2.4.0 d'AMD : bonne image, "
     "le moins cher des FSR."),
    ("fsr4", "FSR 4.1.1 (vrai FSR 4)", "Le réseau de neurones de FSR 4, en INT8 pour RDNA 3, "
     "fourni par Proton : le plus net, mais ~5 ms de plus par image en 4K (42.8 → 35.7 fps)."),
    ("driver", "FSR 4.1.2 pilote ⚠", "<b>⚠ Trompeur :</b> la DLL du pilote AMD Windows "
     "(amdxcffx64 2.4.0.4541) se dit 4.1.2, mais sur la 7900 GRE elle ne fait pas tourner le "
     "réseau de FSR 4 et coûte ce que coûte FSR 3. Pour le vrai FSR 4 : FSR 4.1.1."),
    ("title", "Sans FSR (upscaler du jeu)", "La FidelityFX intégrée au jeu, depuis "
     "1280 × 720 quelle que soit la sortie : la plus floue."),
]
OUTPUTS = {"1080": (1920, 1080), "1440": (2560, 1440), "2160": (3840, 2160)}
# (value, label, AMD's scale factor of the preset, what it is good for).
PRESETS = [
    ("auto", "Auto", None, ""),
    ("native", "Natif", 1.0, "FSR en anti-aliasing seul : la plus nette, la plus lourde."),
    ("quality", "Qualité", 1.5, "Au bateau, un triangle noir y clignote parfois (#111)."),
    ("balanced", "Équilibré", 1.7, "Pas de triangle noir au bateau, ~2 fps de plus que "
     "Qualité (3 à 7 en 4K)."),
    ("performance", "Performance", 2.0, "Plus rapide, plus douce."),
    ("ultra_performance", "Ultra performance", 3.0, "La plus rapide, nettement floue."),
]


def preset_of(st):
    """The preset that runs: Auto is Équilibré at every size (in 4K too since 2026-12-09: 3 to 7 fps
    more than Qualité in the boat save's scenes, runs cmp-i131-fs1 and fs2 of issue #131)."""
    if st["preset"] != "auto":
        return st["preset"]
    return "balanced"


def preset_text(st):
    """What the chosen preset does at the chosen output size."""
    if st["series_s"]:
        return "Sans effet avec le profil Series S."
    if st["upscaler"] == "title":
        return "Sans effet sans FSR : le jeu calcule en 1280 × 720."
    value = preset_of(st)
    _v, label, factor, note = next(p for p in PRESETS if p[0] == value)
    w, h = OUTPUTS[st["resolution"]]
    size = (f"calculée en {w} × {h}, sans agrandissement" if factor == 1.0 else
            f"calculée en {round(w / factor)} × {round(h / factor)}, agrandie en {w} × {h}")
    head = f"{label} : image " if st["preset"] == "auto" else "Image "
    return head + size + ". " + note

# How far the detailed models and the small objects reach, within the lighter details (preset B's
# VICTORY_LOD_SCALE=0.35 and VICTORY_SMALL_CULL=2.5; the distance is scale * 950 + 50 m, detail.rs).
# The middle is the window's default since 2026-12-09 evening, at Carlos's word after driving with each
# (with preset B's, details came in too late); scripts/play-1080p.sh by itself keeps preset B's.
DISTANCES = [
    ("middle", "Moyenne", "Par défaut. Modèles détaillés jusqu'à 620 m, petits objets coupés "
     "1,5 fois plus tôt. Non mesuré."),
    ("title", "Du jeu", "Les distances du jeu (1 000 m, petits objets comme à l'origine) : les "
     "détails apparaissent le plus tôt, quelques images par seconde de moins en ville (non "
     "mesuré en conduite). Les ombres allégées restent."),
    ("near", "Proche (préréglage B)", "Modèles détaillés jusqu'à 382 m, petits objets coupés "
     "2,5 fois plus tôt : le plus rapide (58 → 64 fps au parking avec les ombres allégées), "
     "mais les détails apparaissent tard en voiture."),
]
DISTANCE_SETTINGS = {
    "middle": ["VICTORY_LOD_SCALE=0.6", "VICTORY_SMALL_CULL=1.5"],
    "title": ["VICTORY_LOD_SCALE=0", "VICTORY_SMALL_CULL=0"],
}
FRAME_RATES = [
    ("60", "60", "Par défaut. Les vidéos d'intro restent à 30, la cadence du jeu."),
    ("30", "30", "La cadence d'origine du jeu."),
    ("120", "120", "Pour un écran rapide ; la limite à 60 de MangoHud.conf est levée "
     "pour cette partie."),
    ("0", "Sans limite", "Aucune attente entre les images ; la limite de MangoHud.conf est "
     "levée."),
]
PROMPTS = [
    ("keyboard", "Touches du clavier", "Les invites du jeu montrent les touches, même si une "
     "manette (Sunshine) est branchée."),
    ("xbox", "Boutons Xbox", "Les images de boutons du jeu."),
    ("auto", "Auto", "Boutons si une manette est branchée au démarrage, touches sinon."),
]
# Frame generation (VICTORY_FIDELITYFX_FRAMEGEN=1), as measured on 2026-12-09 at 1920x1080 with FSR 3.1.6
# (issue #131, runs cmp-i131-fg1 and fgp1; docs/linux-wine.md, "AMD frame generation").
FRAMEGEN_TEXT = ("Une image calculée par FidelityFX d'AMD entre deux images du jeu : deux fois plus "
                 "d'images affichées (parking 71 → 120, piscine 40 → 75), mais 3 à 13 images du jeu "
                 "en moins par seconde, et le jeu répond toujours au rythme de ses propres images. "
                 "Pour un écran à 120 Hz ou plus. La limite d'images compte celles du jeu "
                 "(60 → 120 affichées) ; celle de MangoHud.conf est levée.")
DEFAULTS = {
    "resolution": "1080", "upscaler": "fsr3", "preset": "auto", "detail": True, "distance": "middle",
    "framegen": False,
    "fps": "60", "monitor": "HDMI-1", "windowed": False, "hud": True, "kbm": True,
    "prompts": "keyboard", "cheats": True, "skip_intro": True, "save": "",
    "lab_hud": False, "safe": False, "series_s": False, "radv": True, "build": "diag", "terminal": False,
    "hwrt": True,
    "extra": "",
}


def winpath(p):
    return "Z:" + str(Path(p).resolve()).replace("/", "\\")


def monitors():
    """(name, label) of each monitor xrandr lists, the primary one first marked."""
    try:
        out = subprocess.run(["xrandr", "--listmonitors"], capture_output=True, text=True,
                             timeout=5).stdout
    except (OSError, subprocess.SubprocessError):
        return []
    found = []
    for line in out.splitlines()[1:]:
        f = line.split()
        if len(f) < 4:
            continue
        size = re.match(r"(\d+)/\d+x(\d+)", f[2])
        label = f[-1] + (f" ({size[1]} × {size[2]})" if size else "")
        if "*" in f[1]:
            label += ", principal"
        found.append((f[-1], label))
    return found


def refresh_rates():
    """The current refresh rate in Hz of each connected output xrandr lists, by name; the primary
    one also under ""."""
    try:
        out = subprocess.run(["xrandr"], capture_output=True, text=True, timeout=5).stdout
    except (OSError, subprocess.SubprocessError):
        return {}
    rates, names = {}, []
    for line in out.splitlines():
        head = re.match(r"(\S+) connected( primary)?", line)
        if head:
            names = [head[1]] + ([""] if head[2] else [])
            continue
        if not line.startswith(" "):
            names = []
        now = re.search(r"([\d.]+)\*", line)
        if now and names:
            for name in names:
                rates.setdefault(name, float(now[1]))
    return rates


def framegen_text(st, rates):
    """What frame generation does, and what stands in its way with these choices."""
    if st["series_s"] or st["upscaler"] == "title":
        return "Sans effet sans FSR : elle prend ses données à l'agrandissement du FSR."
    hz = rates.get(st["monitor"])
    if hz and hz < 100:
        screen = st["monitor"] or "L'écran principal"
        return FRAMEGEN_TEXT + (f" <b>⚠ {screen} est à {hz:.0f} Hz :</b> il ne montre pas plus de "
                                f"{hz:.0f} images, rien à y gagner.")
    return FRAMEGEN_TEXT


def saves():
    """(Wine path, label) of the data folders that hold a save, ours first."""
    found = []
    for d in sorted(GAMES.glob("victory-data-*")):
        name = d.name[len("victory-data-"):]
        if d.is_dir() and not NOT_A_SAVE.search(d.name) and any(d.iterdir()):
            found.append((winpath(d), name))
    return found


def builds():
    return [b for b in ("diag", "release") if (TARGET / b / "victory.exe").is_file()]


def game_running():
    """The pid of a running victory.exe, or None."""
    me = os.getpid()
    for d in Path("/proc").iterdir():
        if not d.name.isdigit() or int(d.name) == me:
            continue
        try:
            cmd = (d / "cmdline").read_bytes()
        except OSError:
            continue
        if b"victory.exe" in cmd and b"launcher.py" not in cmd:
            return int(d.name)
    return None


def plan(st):
    """The environment, the words after play-1080p.sh and what cannot be done, for choices st."""
    env, words, settings, problems = {}, [], [], []
    framegen = False
    series_s = st["series_s"]
    lab_hud = st["lab_hud"] and st["hud"]
    if series_s:
        words.append("--series-s")
    if lab_hud:
        words.append("--lab-hud")
    if st["safe"]:
        words.append("--safe")
    if st["windowed"]:
        words.append("--windowed")
    if not st["hud"]:
        words.append("--no-hud")
    if st["build"] == "release":
        words.append("--release")
    if st["monitor"]:
        env["VICTORY_SCREEN"] = st["monitor"]
    if not series_s:
        if st["resolution"] == "1440":
            settings.append("VICTORY_OUTPUT=2560x1440")
        elif st["resolution"] == "2160":
            settings += ["VICTORY_OUTPUT=3840x2160", "VICTORY_UI_PLANE_720=0"]
        up = st["upscaler"]
        if up == "title":
            env["FIDELITYFX_DIR"] = "none"
        elif not (FX_DIR / "amd_fidelityfx_upscaler_dx12.dll").is_file():
            problems.append(f"Pas de amd_fidelityfx_upscaler_dx12.dll dans {FX_DIR} : "
                            "seul l'upscaler du jeu est possible.")
        elif up == "fsr4":
            env["FSR4_LIBRARY"] = "/none"
            settings.append("VICTORY_FSR_VERSION=4.1.1")
        elif up == "driver":
            if not DRIVER_FSR.is_file():
                problems.append(f"Pas de {DRIVER_FSR} : le FSR pilote n'est pas là.")
            settings.append("VICTORY_FSR_VERSION=4.1.2")
        if up != "title" and (st["preset"] != "auto" or st["resolution"] == "2160"):
            settings.append(f"VICTORY_FSR_4K={preset_of(st)}")
        if st["framegen"] and up != "title":
            if FRAMEGEN.is_file():
                settings.append("VICTORY_FIDELITYFX_FRAMEGEN=1")
                framegen = True
            else:
                problems.append(f"Pas de {FRAMEGEN.name} dans {FX_DIR} : pas de génération "
                                "d'images (docs/linux-wine.md, « AMD frame generation »).")
    if not st["detail"]:
        settings += ["VICTORY_SHADOW_CASCADES=0", "VICTORY_LOD_SCALE=0",
                     "VICTORY_LOW_SHADOWS=0", "VICTORY_SMALL_CULL=0"]
    else:
        settings += DISTANCE_SETTINGS.get(st["distance"], [])
    interval = {"30": "33.333", "120": "8.333", "0": "0"}.get(st["fps"])
    if interval:
        settings.append(f"VICTORY_FRAME_INTERVAL_MS={interval}")
    # MangoHud's limit counts every present, the generated ones too.
    if (st["fps"] in ("120", "0") or framegen) and st["hud"] and not lab_hud:
        env["MANGOHUD_CONFIG"] = "read_cfg,fps_limit=0"
    if not st["kbm"]:
        settings += ["VICTORY_KBM_GTA=0", "VICTORY_MOUSE_CAMERA=0"]
    elif st["prompts"] != "keyboard":
        settings.append(f"VICTORY_PROMPTS={st['prompts']}")
    if not st["cheats"]:
        settings.append("VICTORY_CHEATS=0")
    if not st["skip_intro"]:
        settings.append("VICTORY_SKIP_BINK=0")
    if not st["radv"] and RADV.is_file():
        settings.append("VICTORY_RADV_KEEP_CHUNKS=0")
    # The title's ray tracing on the card's ray-tracing hardware (issue #145): the build's default
    # since 2026-12-11.
    if not st["hwrt"]:
        settings.append("VICTORY_HWRT=0")
    if st["save"]:
        env["VICTORY_DATA_DIR"] = st["save"]
    try:
        settings += shlex.split(st["extra"])
    except ValueError as e:
        problems.append(f"Réglages en plus illisibles : {e}")
    if not (TARGET / st["build"] / "victory.exe").is_file():
        problems.append(f"Pas de victory.exe dans {TARGET / st['build']} : compile-le d'abord "
                        "(README, « Run it on Linux »).")
    return env, words + settings, problems


def script(st, warm=False):
    """The chosen line as a bash script that runs alone; KEY=VALUE words after it win."""
    env, words, _ = plan(st)
    when = datetime.datetime.now().strftime("%Y-%m-%d %H:%M")
    lines = [
        "#!/bin/bash",
        f"# Written by scripts/launcher.sh on {when}. Runs again as is: bash {LAST}",
        "# (options and KEY=VALUE words after it are added at the end of the line, and win).",
    ]
    lines += [f"export {k}={shlex.quote(v)}" for k, v in env.items()]
    line = [str(PLAY)] + (["--warm"] if warm else []) + words
    lines.append("exec " + " ".join(shlex.quote(w) for w in line) + ' "$@"')
    return "\n".join(lines) + "\n"


def load_state():
    st = dict(DEFAULTS)
    try:
        st.update({k: v for k, v in json.loads(STATE.read_text()).items() if k in DEFAULTS})
    except (OSError, ValueError):
        pass
    return st


def terminal(argv):
    """argv in a terminal window that waits for Enter at the end, or None if there is none."""
    held = ["bash", "-c", '"$@"; echo; read -rp "Entrée pour fermer… "', "_"] + argv
    for term, pre in (("kitty", []), ("alacritty", ["-e"]), ("kgx", ["--"])):
        if shutil.which(term):
            return [term] + pre + held
    return None


if __name__ == "__main__" and "--print" in sys.argv:
    sys.stdout.write(script(load_state(), warm="--warm" in sys.argv))
    sys.exit(0)

import gi  # noqa: E402  (the window only: --print needs no display)

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gio, GLib, Gtk  # noqa: E402


class Launcher(Adw.ApplicationWindow):
    def __init__(self, app):
        super().__init__(application=app, title="VIctory : lanceur")
        self.set_default_size(760, 940)
        self.st = load_state()
        self.rows = {}
        self.choices = {}

        self.monitors = [("", "Écran principal")] + monitors()
        self.rates = refresh_rates()
        if self.st["monitor"] not in [m for m, _ in self.monitors]:
            self.st["monitor"] = ""
        self.saves = [("", "Ma partie (victory.toml)")] + saves()
        if self.st["save"] not in [s for s, _ in self.saves]:
            self.st["save"] = ""
        have = builds()
        self.builds = [(b, b, "Le build des mesures (diagnostics)." if b == "diag" else
                        "Sans les diagnostics.") for b in have] or \
            [("diag", "diag", "Pas encore compilé.")]
        if self.st["build"] not in [b for b, *_ in self.builds]:
            self.st["build"] = self.builds[0][0]

        page = Adw.PreferencesPage()

        g = self.group(page, "Image", "Ce que la carte calcule et à quelle taille.")
        self.choice(g, "resolution", "Résolution de sortie", RESOLUTIONS)
        self.choice(g, "upscaler", "FSR (version)", UPSCALERS)
        self.choice(g, "preset", "Qualité du FSR",
                    [(v, label, preset_text) for v, label, *_ in PRESETS])
        self.switch(g, "hwrt", "Ray tracing",
                    "Activé par défaut. La lumière indirecte et les reflets du jeu, tracés par "
                    "le matériel de ray tracing de la carte (DXR 1.1). Désactivé : les "
                    "substituts d'avant, ~10 fps de plus (parking 57 → 66, café 56 → 69). "
                    "Sans effet en mode sûr (toujours désactivé).")
        self.switch(g, "detail", "Détails allégés (préréglage B)",
                    "2 cascades d'ombres, ombres en 1280 px, modèles détaillés jusqu'à 382 m, "
                    "petits objets coupés plus tôt : 58 → 64 fps au parking. Désactivé : les "
                    "détails du jeu.")
        self.choice(g, "distance", "Distance des détails", DISTANCES)
        self.choice(g, "fps", "Images par seconde", FRAME_RATES)
        self.switch(g, "framegen", "Génération d'images (AMD FidelityFX)", FRAMEGEN_TEXT)

        g = self.group(page, "Écran", None)
        self.choice(g, "monitor", "Moniteur",
                    [(m, label, "La fenêtre du jeu couvre ce moniteur.")
                     for m, label in self.monitors])
        self.switch(g, "windowed", "Fenêtré",
                    "Une fenêtre au lieu de couvrir tout le moniteur.")
        self.switch(g, "hud", "MangoHud",
                    "Le compteur d'images et la charge de la carte par-dessus le jeu.")

        g = self.group(page, "Commandes", None)
        self.switch(g, "kbm", "Clavier et souris PC",
                    "Un clic gauche dans la fenêtre capture la souris (F2 ou Échap la "
                    "relâche), caméra à la souris, touches PC classiques, conduite au clavier. "
                    "Désactivé : la manette virtuelle d'avant.")
        self.choice(g, "prompts", "Invites à l'écran", PROMPTS)
        self.switch(g, "cheats", "Codes de triche",
                    "Ctrl+Alt+chiffre : codes du mode histoire ; Ctrl+Alt+Maj+2 : caméra libre. "
                    "Rien ne change tant qu'on n'appuie pas.")

        g = self.group(page, "Démarrage", "Entrée est pressée toute seule de 12 à 48 s : "
                       "le monde arrive ~30 s après le lancement.")
        self.switch(g, "skip_intro", "Passer les logos et vidéos d'intro",
                    "Les vidéos dans le jeu et les menus jouent normalement.")
        self.choice(g, "save", "Partie",
                    [(s, label, "Le dossier de données (profil, sauvegardes) : la partie y "
                      "écrit.") for s, label in self.saves])

        g = self.group(page, "Avancé", None)
        more = Adw.ExpanderRow(title="Plus d'options",
                               subtitle="Dépannage, pilote, build, réglages à la main.")
        g.add(more)
        self.switch(more, "lab_hud", "Compteur détaillé du Lab",
                    "MangoHud avec les champs du rapport PortWatch Lab (fps, temps d'image, "
                    "carte, VRAM, RAM, CPU) à la place de MangoHud.conf, sans limite d'images.")
        self.switch(more, "safe", "Mode sûr",
                    "Sans les techniques récentes et plus rapides : le premier essai quand "
                    "quelque chose cloche.")
        self.switch(more, "series_s", "Profil Series S",
                    "1080p calculé en 1280 × 720 par la FidelityFX du jeu, moins de mémoire "
                    "annoncée au jeu. Ignore résolution et FSR.")
        if RADV.is_file():
            self.switch(more, "radv", "Pilote RADV patché",
                        "Activé par défaut. Garde les morceaux de flux de commandes : piscine "
                        "28.4 → 30.0 fps en 4K (23.7 → 29.1 avant VICTORY_LIST_BY_SIZE). "
                        "Désactivé : le pilote du système.")
        self.choice(more, "build", "Build", self.builds)
        self.switch(more, "terminal", "Sortie dans un terminal",
                    "Le texte du jeu dans une fenêtre de terminal, pas seulement dans le "
                    "journal.")
        extra = Adw.EntryRow(title="Réglages en plus (CLÉ=VALEUR …)", text=self.st["extra"])
        extra.connect("changed", lambda r: self.set("extra", r.get_text()))
        more.add_row(extra)

        g = self.group(page, "Le script lancé", f"Écrit dans {LAST} à chaque lancement : il "
                       "relance la même partie sans cette fenêtre.")
        self.preview = Gtk.TextView(editable=False, monospace=True, wrap_mode=Gtk.WrapMode.CHAR,
                                    top_margin=8, bottom_margin=8, left_margin=8,
                                    right_margin=8)
        self.preview.add_css_class("card")
        g.add(self.preview)

        self.banner = Adw.Banner()
        self.toasts = Adw.ToastOverlay(child=page)
        body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        body.append(self.banner)
        body.append(self.toasts)
        page.set_vexpand(True)

        bar = Gtk.Box(spacing=12, margin_top=12, margin_bottom=12, margin_start=12,
                      margin_end=12, halign=Gtk.Align.END)
        save = Gtk.Button(label="Enregistrer le .sh…")
        save.connect("clicked", self.on_save)
        self.warm = Gtk.Button(label="Préchauffer les pipelines",
                               tooltip_text="Sans jouer : chaque pipeline des parties "
                               "précédentes préparé avec ces réglages (quelques minutes, à "
                               "faire après un changement de build, de réglages ou de pilote).")
        self.warm.connect("clicked", lambda _b: self.launch(warm=True))
        self.play = Gtk.Button(label="Jouer")
        self.play.add_css_class("suggested-action")
        self.play.add_css_class("pill")
        self.play.connect("clicked", lambda _b: self.launch(warm=False))
        for b in (save, self.warm, self.play):
            bar.append(b)

        view = Adw.ToolbarView(content=body)
        view.add_top_bar(Adw.HeaderBar())
        view.add_bottom_bar(bar)
        self.set_content(view)
        self.refresh()
        GLib.timeout_add_seconds(2, self.watch)

    # Rows.
    def group(self, page, title, description):
        g = Adw.PreferencesGroup(title=title, description=description)
        page.add(g)
        return g

    def add(self, parent, row):
        (parent.add_row if isinstance(parent, Adw.ExpanderRow) else parent.add)(row)

    def choice(self, parent, key, title, choices):
        row = Adw.ComboRow(title=title, model=Gtk.StringList.new([c[1] for c in choices]))
        values = [c[0] for c in choices]
        row.set_selected(values.index(self.st[key]) if self.st[key] in values else 0)

        def changed(r, _p):
            self.set(key, choices[r.get_selected()][0])
        row.connect("notify::selected", changed)
        self.rows[key] = row
        self.choices[key] = choices
        self.add(parent, row)

    def switch(self, parent, key, title, what):
        row = Adw.SwitchRow(title=title, subtitle=what, active=self.st[key])
        row.connect("notify::active", lambda r, _p: self.set(key, r.get_active()))
        self.rows[key] = row
        self.add(parent, row)

    def set(self, key, value):
        self.st[key] = value
        try:
            CONFIG.mkdir(parents=True, exist_ok=True)
            STATE.write_text(json.dumps(self.st, indent=1, ensure_ascii=False) + "\n")
        except OSError:
            pass
        self.refresh()

    # What can be chosen follows from the other choices.
    def refresh(self):
        st = self.st
        for key in ("resolution", "upscaler"):
            self.rows[key].set_sensitive(not st["series_s"])
        self.rows["preset"].set_sensitive(not st["series_s"] and st["upscaler"] != "title")
        self.rows["framegen"].set_sensitive(not st["series_s"] and st["upscaler"] != "title")
        self.rows["framegen"].set_subtitle(framegen_text(st, self.rates))
        self.rows["prompts"].set_sensitive(st["kbm"])
        self.rows["distance"].set_sensitive(st["detail"])
        self.rows["hwrt"].set_sensitive(not st["safe"])
        self.rows["lab_hud"].set_sensitive(st["hud"])
        # Each list's line under it: the chosen entry's text (some depend on other choices).
        for key, choices in self.choices.items():
            what = choices[self.rows[key].get_selected()][2]
            self.rows[key].set_subtitle(what(st) if callable(what) else what)
        self.preview.get_buffer().set_text(script(st).rstrip("\n"))
        self.watch()

    def watch(self):
        pid = game_running()
        _env, _words, problems = plan(self.st)
        if pid:
            self.banner.set_title(f"Le jeu tourne déjà (pid {pid}) : ferme-le avant d'en "
                                  "lancer un autre.")
        elif problems:
            self.banner.set_title(problems[0])
        self.banner.set_revealed(bool(pid or problems))
        self.play.set_sensitive(not pid and not problems)
        self.warm.set_sensitive(not pid and not problems)
        return True

    # Actions.
    def launch(self, warm):
        if game_running():
            return self.watch()
        text = script(self.st, warm=warm)
        CONFIG.mkdir(parents=True, exist_ok=True)
        target = CONFIG / "last-warm.sh" if warm else LAST
        target.write_text(text)
        target.chmod(0o755)
        LOGS.mkdir(parents=True, exist_ok=True)
        log = LOGS / (datetime.datetime.now().strftime("%Y-%m-%d_%H%M%S")
                      + ("-warm" if warm else "") + ".log")
        argv = ["bash", "-c", 'bash "$1" 2>&1 | tee "$2"', "_", str(target), str(log)]
        held = terminal(argv) if (warm or self.st["terminal"]) else None
        with open(os.devnull, "rb") as null, open(log if held is None else os.devnull, "ab") as out:
            subprocess.Popen(held or ["bash", str(target)], cwd=REPO, stdin=null, stdout=out,
                             stderr=subprocess.STDOUT, start_new_session=True)
        print(f"{target} lancé, journal : {log}", flush=True)
        self.toasts.add_toast(Adw.Toast(title=f"Lancé : journal dans {log}", timeout=3))
        if not warm:
            GLib.timeout_add(1500, lambda: self.get_application().quit())

    def on_save(self, _button):
        dialog = Gtk.FileDialog(title="Enregistrer le lanceur", initial_name="victory-partie.sh")
        dialog.set_initial_folder(Gio.File.new_for_path(str(HOME)))

        def done(d, result):
            try:
                f = d.save_finish(result)
            except GLib.Error:
                return
            p = Path(f.get_path())
            p.write_text(script(self.st))
            p.chmod(0o755)
            self.toasts.add_toast(Adw.Toast(title=f"Enregistré : {p}", timeout=3))
        dialog.save(self, None, done)


def main():
    app = Adw.Application(application_id="io.github.borntofrag34.VictoryLauncher",
                          flags=Gio.ApplicationFlags.NON_UNIQUE)
    app.connect("activate", lambda a: Launcher(a).present())
    return app.run([sys.argv[0]])


if __name__ == "__main__":
    sys.exit(main())
