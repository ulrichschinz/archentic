#!/usr/bin/env python3
"""Remember the person's desktop before a check and put it back afterwards.

Used by the `setup`/`verify`/`restore` commands of checks/E2, E3 and U2 (they run in checks/).
`archyctl check` gives every check file a scratch directory in $ARCHENTIC_CHECK_TMP that lives
for all asks of the file; the state goes there.

    desktop_state.py save STATE                 remember everything below
    desktop_state.py restore STATE PART...      put PARTs back (theme text speech sound windows)
    desktop_state.py verify CHECK STATE [ARG]   exit 0 if CHECK holds
        text-bigger    GTK, ghostty and the shell strip have a bigger font than in STATE
        speech-slower  audio.toml `speed` is smaller than in STATE (missing = 1.0)
        unmuted        the default output is not muted and its volume is above 0
        stacked        the windows of the workspace that was active in STATE are in one group
        theme NAME     the current theme is NAME
    desktop_state.py mute STATE                 mute the default output (after save)
    desktop_state.py avoid-theme NAME           if NAME is the current theme, switch to another one
    desktop_state.py open-windows N STATE       open N small kitty windows (class archentic-check) on
                                                the active workspace, so "the windows here" are N+
    desktop_state.py close-windows STATE        close them again

Only standard library; talks to gsettings, theme, wpctl, hyprctl, pkill. Prints what it does,
in English (the output goes into checks.jsonl, not to the person).
"""
from __future__ import annotations

import base64
import json
import os
import re
import signal
import subprocess
import sys
import time
import tomllib
from pathlib import Path

HOME = Path.home()
CONFIG = Path(os.environ.get("XDG_CONFIG_HOME", HOME / ".config"))
DATA = Path(os.environ.get("XDG_DATA_HOME", HOME / ".local" / "share"))
# Stufe 0: archyctl check sets ARCHENTIC_CONFIG_DIR and ARCHENTIC_DATA_DIR for the instance it
# runs against (normally the test instance); ghostty and Brave are the person's real desktop.
ARCHENTIC_CONFIG = Path(os.environ.get("ARCHENTIC_CONFIG_DIR") or CONFIG / "archentic")
ARCHENTIC_DATA = Path(os.environ.get("ARCHENTIC_DATA_DIR") or DATA / "archentic")
GHOSTTY = CONFIG / "ghostty" / "config"
SHELL_TOML = Path(os.environ.get("ARCHENTIC_DESKTOP_SHELL_CONFIG") or ARCHENTIC_CONFIG / "shell.toml")
AUDIO_TOML = Path(os.environ.get("ARCHENTIC_AUDIO_CONFIG") or ARCHENTIC_CONFIG / "audio.toml")
DESKTOP_BASE = Path(os.environ.get("ARCHENTIC_DESKTOP_BASE_FILE") or ARCHENTIC_DATA / "desktop-base.json")
BRAVE_DIR = CONFIG / "BraveSoftware" / "Brave-Browser"
BRAVE_PREFS = BRAVE_DIR / "Default" / "Preferences"
GTK_SCHEMA = "org.gnome.desktop.interface"
GTK_KEY = "text-scaling-factor"
SINK = "@DEFAULT_AUDIO_SINK@"

# Files that belong to each part, restored byte for byte.
PART_FILES = {
    "text": [GHOSTTY, SHELL_TOML, DESKTOP_BASE],
    "speech": [AUDIO_TOML],
}
PARTS = ("theme", "text", "speech", "sound", "windows")


def run(*cmd: str, check: bool = False) -> str:
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired) as e:
        if check:
            raise RuntimeError(f"{cmd[0]}: {e}") from e
        return ""
    if check and p.returncode != 0:
        raise RuntimeError(f"{' '.join(cmd)}: exit {p.returncode}: {p.stderr.strip() or p.stdout.strip()}")
    return p.stdout.strip()


# ---- reading the current state ------------------------------------------------------------

def theme() -> str | None:
    return run("theme", "current") or None


def gtk_scale() -> float | None:
    out = run("gsettings", "get", GTK_SCHEMA, GTK_KEY)
    try:
        return float(out)
    except ValueError:
        return None


def ghostty_font_size(text: str | None) -> float | None:
    if text is None:
        return None
    size = None
    for line in text.splitlines():
        m = re.match(r"\s*font-size\s*=\s*([0-9.]+)", line)
        if m:
            size = float(m.group(1))  # the last one wins, as in ghostty
    return size


def toml_number(text: str | None, key: str, default: float) -> float:
    if not text:
        return default
    try:
        value = tomllib.loads(text).get(key, default)
        return float(value)
    except (tomllib.TOMLDecodeError, TypeError, ValueError):
        return default


def read_file(path: Path) -> str | None:
    try:
        return path.read_text()
    except FileNotFoundError:
        return None


def brave_zoom() -> object:
    try:
        prefs = json.loads(BRAVE_PREFS.read_text())
    except (OSError, ValueError):
        return None
    return (prefs.get("partition") or {}).get("default_zoom_level")


def brave_profiles() -> list[Path]:
    """Preferences of every Brave profile (as the desktop module finds them)."""
    try:
        dirs = sorted(BRAVE_DIR.iterdir())
    except OSError:
        return []
    return [d / "Preferences" for d in dirs
            if (d.name == "Default" or d.name.startswith("Profile ")) and (d / "Preferences").is_file()]


def brave_zooms() -> dict[str, object]:
    """`partition.default_zoom_level` of every profile, by Preferences path."""
    out: dict[str, object] = {}
    for prefs in brave_profiles():
        try:
            out[str(prefs)] = (json.loads(prefs.read_text()).get("partition") or {}).get("default_zoom_level")
        except (OSError, ValueError):
            continue
    return out


def brave_running() -> bool:
    return bool(run("pgrep", "-x", "brave"))


def restore_brave(saved: dict) -> list[str]:
    """Put Brave's default zoom back. While Brave runs it keeps its preferences in memory and
    writes them on exit, so the file is only changed when Brave is closed; a running Brave with a
    different zoom is reported (it was opened after the change was written)."""
    before = saved.get("brave_zooms")
    if before is None:  # state saved by an older version: Default only, information only
        if brave_zoom() != saved.get("brave_zoom"):
            print(f"WARNING: Brave default zoom is {brave_zoom()!r}, was {saved.get('brave_zoom')!r}")
        return []
    now = brave_zooms()
    changed = [p for p in before if now.get(p) != before[p]]
    if not changed:
        return []
    if brave_running():
        print(f"WARNING: Brave runs and its default zoom differs from before in {len(changed)} profile(s); "
              "not changed back (Brave would overwrite it; set it in Brave: Settings, Appearance, Page zoom)")
        return []
    problems = []
    for path in changed:
        try:
            prefs = json.loads(Path(path).read_text())
            partition = prefs.setdefault("partition", {})
            if before[path] is None:
                partition.pop("default_zoom_level", None)
            else:
                partition["default_zoom_level"] = before[path]
            tmp = Path(path + ".archentic-check.tmp")
            tmp.write_text(json.dumps(prefs, separators=(",", ":")))
            tmp.replace(path)
            print(f"brave: default zoom set back in {path}")
        except (OSError, ValueError) as e:
            problems.append(f"brave {path}: {e}")
    after = brave_zooms()
    still = [p for p in before if after.get(p) != before[p]]
    if still:
        problems.append(f"brave default zoom in {', '.join(still)} is not back")
    return problems


def sink() -> dict | None:
    out = run("wpctl", "get-volume", SINK)
    m = re.match(r"Volume:\s*([0-9.]+)", out)
    if not m:
        return None
    first = run("wpctl", "inspect", SINK).splitlines()
    node_id = re.match(r"id (\d+)", first[0]) if first else None
    return {"volume": float(m.group(1)), "muted": "[MUTED]" in out,
            "id": node_id.group(1) if node_id else None}


def clients() -> list[dict]:
    out = run("hyprctl", "-j", "clients")
    try:
        return json.loads(out) if out else []
    except ValueError:
        return []


def windows() -> dict:
    active_ws = run("hyprctl", "-j", "activeworkspace")
    active_win = run("hyprctl", "-j", "activewindow")
    try:
        ws = json.loads(active_ws).get("id") if active_ws else None
    except ValueError:
        ws = None
    try:
        win = json.loads(active_win).get("address") if active_win else None
    except ValueError:
        win = None
    return {
        "active_workspace": ws,
        "active_window": win,
        "clients": {
            c["address"]: {
                "class": c.get("class"),
                "workspace": (c.get("workspace") or {}).get("id"),
                "floating": bool(c.get("floating")),
                "fullscreen": c.get("fullscreen", 0),
                "fullscreen_client": c.get("fullscreenClient", 0),
                "grouped": list(c.get("grouped") or []),
            }
            for c in clients() if c.get("address") and c.get("mapped", True)
        },
    }


def encode(text: str | None) -> str | None:
    return None if text is None else base64.b64encode(text.encode()).decode()


def decode(blob: str | None) -> str | None:
    return None if blob is None else base64.b64decode(blob).decode()


def save(state_path: Path) -> None:
    files = {str(p): encode(read_file(p)) for part in PART_FILES.values() for p in part}
    state = {
        "theme": theme(),
        "gtk_scale": gtk_scale(),
        "files": files,
        "brave_zoom": brave_zoom(),
        "brave_zooms": brave_zooms(),
        "sink": sink(),
        "windows": windows(),
    }
    state_path.parent.mkdir(parents=True, exist_ok=True)
    state_path.write_text(json.dumps(state, indent=1))
    w = state["windows"]
    print(f"saved: theme {state['theme']}, gtk text scale {state['gtk_scale']}, "
          f"ghostty font-size {ghostty_font_size(read_file(GHOSTTY))}, sound {state['sink']}, "
          f"workspace {w['active_workspace']} with "
          f"{sum(1 for c in w['clients'].values() if c['workspace'] == w['active_workspace'])} windows")


def load(state_path: Path) -> dict:
    return json.loads(state_path.read_text())


# ---- putting it back ------------------------------------------------------------------------

def hypr(lua_body: str) -> None:
    """Run a Lua function in Hyprland (0.5x: `hyprctl dispatch` takes Lua)."""
    out = run("hyprctl", "dispatch", f"function() {lua_body} end")
    if out.strip() != "ok":
        raise RuntimeError(f"hyprctl: {out.strip()}")


def lua_window(address: str) -> str:
    if not re.fullmatch(r"0x[0-9a-fA-F]+", address):
        raise ValueError(f"bad window address {address!r}")
    return f"local w = hl.get_window('address:{address}'); if w == nil then return end; "


def restore_windows(saved: dict) -> list[str]:
    problems: list[str] = []
    changed = False
    now = windows()["clients"]
    for addr, before in saved["clients"].items():
        cur = now.get(addr)
        if cur is None:
            continue  # closed meanwhile: nothing to put back
        try:
            if cur["grouped"] and not before["grouped"]:
                hypr(lua_window(addr) + "if w.group ~= nil then w.group:remove(w) end")
                changed = True
            if cur["floating"] != before["floating"]:
                hypr(lua_window(addr) + "hl.dispatch(hl.dsp.window.float({ action = 'toggle', window = w }))")
                changed = True
            if (cur["fullscreen"], cur["fullscreen_client"]) != (before["fullscreen"], before["fullscreen_client"]):
                hypr(lua_window(addr) + "hl.dispatch(hl.dsp.window.fullscreen_state({ internal = %d, client = %d, "
                     "window = w }))" % (before["fullscreen"], before["fullscreen_client"]))
                changed = True
            if cur["workspace"] != before["workspace"] and isinstance(before["workspace"], int):
                hypr(lua_window(addr) + "hl.dispatch(hl.dsp.window.move({ workspace = %d, follow = false, "
                     "window = w }))" % before["workspace"])
                changed = True
        except (RuntimeError, ValueError) as e:
            problems.append(f"window {addr} ({before['class']}): {e}")
    active = windows()["active_window"]
    if (changed or active != saved.get("active_window")) and saved.get("active_window") in now:
        try:
            hypr(lua_window(saved["active_window"]) + "hl.dispatch(hl.dsp.focus({ window = w }))")
        except (RuntimeError, ValueError) as e:
            problems.append(f"focus: {e}")
    after = windows()["clients"]
    for addr, before in saved["clients"].items():
        cur = after.get(addr)
        if cur is None:
            continue
        for key in ("floating", "fullscreen", "workspace"):
            if cur[key] != before[key]:
                problems.append(f"window {addr} ({before['class']}): {key} is {cur[key]}, was {before[key]}")
        if cur["grouped"] and not before["grouped"]:
            problems.append(f"window {addr} ({before['class']}): still in a group")
    print("windows: " + ("put back" if changed else "unchanged"))
    return problems


def restore_files(saved: dict, paths: list[Path]) -> list[str]:
    problems = []
    for path in paths:
        before = decode(saved["files"].get(str(path)))
        now = read_file(path)
        if now == before:
            continue
        try:
            if before is None:
                path.unlink(missing_ok=True)
                print(f"removed {path} (did not exist before)")
            else:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(before)
                print(f"restored {path}")
        except OSError as e:
            problems.append(f"{path}: {e}")
            continue
        if path == GHOSTTY:
            # Ghostty reloads its configuration on SIGUSR2 (1.2+; machine has 1.4).
            run("pkill", "-USR2", "-x", "ghostty")
            print("ghostty: configuration reloaded")
    return problems


def restore(state_path: Path, parts: list[str]) -> int:
    saved = load(state_path)
    problems: list[str] = []
    for part in parts:
        if part not in PARTS:
            problems.append(f"unknown part {part!r}")
            continue
        if part == "theme":
            if saved["theme"] and theme() != saved["theme"]:
                try:
                    run("theme", "set", saved["theme"], check=True)
                    print(f"theme set back to {saved['theme']}")
                except RuntimeError as e:
                    problems.append(str(e))
            if saved["theme"] and theme() != saved["theme"]:
                problems.append(f"theme is {theme()}, was {saved['theme']}")
        elif part == "text":
            if saved["gtk_scale"] is not None and gtk_scale() != saved["gtk_scale"]:
                try:
                    run("gsettings", "set", GTK_SCHEMA, GTK_KEY, str(saved["gtk_scale"]), check=True)
                    print(f"gtk text scale set back to {saved['gtk_scale']}")
                except RuntimeError as e:
                    problems.append(str(e))
            problems += restore_files(saved, PART_FILES["text"])
            problems += restore_brave(saved)
        elif part == "speech":
            problems += restore_files(saved, PART_FILES["speech"])
        elif part == "sound":
            before = saved["sink"]
            if before:
                if before.get("id") and (sink() or {}).get("id") != before["id"]:
                    run("wpctl", "set-default", before["id"])
                    print(f"default output set back to node {before['id']}")
                now = sink() or {}
                if now.get("muted") != before["muted"]:
                    run("wpctl", "set-mute", SINK, "1" if before["muted"] else "0")
                    print(f"mute set back to {before['muted']}")
                if abs((now.get("volume") or 0) - before["volume"]) > 0.005:
                    run("wpctl", "set-volume", SINK, f"{before['volume']:.2f}")
                    print(f"volume set back to {before['volume']:.2f}")
                now = sink() or {}
                if now.get("muted") != before["muted"] or abs((now.get("volume") or 0) - before["volume"]) > 0.005:
                    problems.append(f"sound is {now}, was {before}")
        elif part == "windows":
            problems += restore_windows(saved["windows"])
    for p in problems:
        print(f"NOT RESTORED: {p}")
    return 1 if problems else 0


# ---- checks ---------------------------------------------------------------------------------

def verify(what: str, state_path: Path | None, arg: str | None) -> int:
    saved = load(state_path) if state_path else {}
    if what == "text-bigger":
        files = {k: decode(v) for k, v in saved["files"].items()}
        results = [
            ("gtk", saved["gtk_scale"] or 1.0, gtk_scale() or 1.0),
            ("ghostty", ghostty_font_size(files.get(str(GHOSTTY))), ghostty_font_size(read_file(GHOSTTY))),
            ("shell", toml_number(files.get(str(SHELL_TOML)), "text_scale", 1.0),
             toml_number(read_file(SHELL_TOML), "text_scale", 1.0)),
        ]
        ok = True
        gtk_bigger = results[0][2] > results[0][1]
        for name, before, now in results:
            bigger = before is not None and now is not None and now > before
            if name == "ghostty" and not bigger and before == now and gtk_bigger:
                # ghostty multiplies font-size by GTK's text factor (desktop's default
                # ghostty_scaling = "gtk"), so an unchanged font-size still grows on screen
                print(f"ghostty: font-size {before} unchanged, grows with the GTK factor")
                continue
            ok &= bigger
            print(f"{name}: {before} -> {now} {'bigger' if bigger else 'NOT bigger'}")
        print(f"brave (information only): {saved['brave_zoom']!r} -> {brave_zoom()!r}")
        return 0 if ok else 1
    if what == "speech-slower":
        before = toml_number(decode(saved["files"].get(str(AUDIO_TOML))), "speed", 1.0)
        now = toml_number(read_file(AUDIO_TOML), "speed", 1.0)
        print(f"speed: {before} -> {now}")
        return 0 if now < before else 1
    if what == "unmuted":
        now = sink()
        print(f"default output: {now}")
        return 0 if now and not now["muted"] and now["volume"] > 0 else 1
    if what == "stacked":
        ws = saved["windows"]["active_workspace"]
        now = windows()["clients"]
        mine = {a: c for a, c in now.items() if c["workspace"] == ws and not c["floating"]}
        groups = {tuple(sorted(c["grouped"])) for c in mine.values()}
        print(f"workspace {ws}: {len(mine)} tiled windows, groups {sorted(groups)}")
        ok = len(mine) >= 2 and len(groups) == 1 and set(next(iter(groups))) >= set(mine)
        return 0 if ok else 1
    if what == "theme":
        now = theme()
        print(f"theme: {now}")
        return 0 if (now or "").lower() == (arg or "").lower() else 1
    print(f"unknown check {what!r}")
    return 2


TEST_CLASS = "archentic-check"


def opened_path(state_path: Path) -> Path:
    return state_path.with_name(state_path.stem + "-windows.json")


def open_windows(n: int, state_path: Path) -> int:
    """Open n kitty windows that only wait, on the active workspace; remember their pids."""
    pids = []
    for i in range(n):
        p = subprocess.Popen(["kitty", "--class", TEST_CLASS, "--title", f"archentic check {i + 1}",
                              "sleep", "900"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL, start_new_session=True)
        pids.append(p.pid)
    opened_path(state_path).write_text(json.dumps(pids))
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        mine = [c for c in clients() if c.get("class") == TEST_CLASS]
        if len(mine) >= n:
            print(f"opened {n} windows on workspace {(mine[0].get('workspace') or {}).get('id')}")
            time.sleep(0.3)  # let the layout settle
            # another window may have taken the focus meanwhile (e.g. a browser asking for
            # attention): "here" must be the test windows' workspace
            try:
                hypr(lua_window(mine[-1]["address"]) + "hl.dispatch(hl.dsp.focus({ window = w }))")
                time.sleep(0.1)
            except (RuntimeError, ValueError, KeyError) as e:
                print(f"focus on a test window: {e}")
            return 0
        time.sleep(0.1)
    print(f"only {len([c for c in clients() if c.get('class') == TEST_CLASS])} of {n} windows appeared")
    return 1


def close_windows(state_path: Path) -> int:
    path = opened_path(state_path)
    try:
        pids = json.loads(path.read_text())
    except (OSError, ValueError):
        print("no windows were opened")
        return 0
    for pid in pids:
        try:
            os.kill(pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline and any(c.get("class") == TEST_CLASS for c in clients()):
        time.sleep(0.1)
    left = [c for c in clients() if c.get("class") == TEST_CLASS]
    path.unlink(missing_ok=True)
    print(f"closed {len(pids)} test windows" + (f", {len(left)} still open" if left else ""))
    return 1 if left else 0


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print(__doc__)
        return 2
    cmd = argv[1]
    try:
        if cmd == "save":
            save(Path(argv[2]))
            return 0
        if cmd == "restore":
            return restore(Path(argv[2]), argv[3:] or list(PARTS))
        if cmd == "verify":
            what = argv[2]
            if what == "theme":
                return verify(what, None, argv[3])
            return verify(what, Path(argv[3]) if len(argv) > 3 else None, None)
        if cmd == "mute":
            run("wpctl", "set-mute", SINK, "1", check=True)
            print(f"default output muted: {sink()}")
            return 0
        if cmd == "avoid-theme":
            name = argv[2].lower()
            if (theme() or "").lower() != name:
                print(f"theme is {theme()}, fine")
                return 0
            names = [n.strip(" *") for n in run("theme", "list").splitlines() if n.strip(" *")]
            other = next(n for n in names if n.lower() != name)
            run("theme", "set", other, check=True)
            print(f"theme was {name}, switched to {other} for the check")
            return 0
        if cmd == "open-windows":
            return open_windows(int(argv[2]), Path(argv[3]))
        if cmd == "close-windows":
            return close_windows(Path(argv[2]))
    except (IndexError, KeyError, StopIteration, RuntimeError, ValueError) as e:
        print(f"{cmd}: {type(e).__name__}: {e}")
        return 2
    print(f"unknown command {cmd!r}")
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
