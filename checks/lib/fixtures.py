#!/usr/bin/env python3
"""Test material for the step 6 checks (E4 to E7), made before an ask and removed afterwards.

Used by the `setup`/`verify`/`restore` commands of checks/E4 to E7 (they run in checks/).
State that `restore` needs goes into the directory given (normally $ARCHENTIC_CHECK_TMP).

    fixtures.py letter OUT                 render a photo-like image of a letter from a health
                                           insurance ("Krankenkasse") asking about changes to the
                                           pension, answer due "bis zum 20." (magick)
    fixtures.py vision-on IMAGE STATE      back up vision.toml to STATE and set test_image = IMAGE,
                                           so vision's `look` returns IMAGE instead of the camera
    fixtures.py vision-restore STATE       put vision.toml back byte for byte (or remove it)
    fixtures.py photos DIR LIST            create DIR (must not exist) with 6 small JPEGs whose
                                           EXIF DateTimeOriginal is 24 to 26 Dec 2025 and 4 decoys
                                           on other days; write the 6 paths to LIST
    fixtures.py photos-remove DIR          remove DIR again (only if photos made it)
    fixtures.py exif-date FILE             print the EXIF DateTimeOriginal of a JPEG
    fixtures.py documents-save STATE       remember which documents exist
    fixtures.py documents-new STATE        print the paths (.md) of documents made since
    fixtures.py documents-remove-new STATE remove the documents made since (every <id>.* file)

Paths (Stufe 0: `archyctl check` sets the variables for the instance it runs against, normally
the test instance): vision.toml is $ARCHENTIC_VISION_CONFIG, else $ARCHENTIC_CONFIG_DIR/vision.toml,
else ~/.config/archentic/vision.toml; documents live in $ARCHENTIC_DOCUMENTS_DIR, else
$ARCHENTIC_DATA_DIR/documents, else ~/.local/share/archentic/documents.
Only standard library plus `magick`. Output in English (it goes into checks.jsonl).
"""
from __future__ import annotations

import datetime as dt
import json
import os
import shutil
import struct
import subprocess
import sys
from pathlib import Path

HOME = Path.home()


def config_dir() -> Path:
    if d := os.environ.get("ARCHENTIC_CONFIG_DIR"):
        return Path(d)
    return Path(os.environ.get("XDG_CONFIG_HOME") or HOME / ".config") / "archentic"


def data_dir() -> Path:
    if d := os.environ.get("ARCHENTIC_DATA_DIR"):
        return Path(d)
    return Path(os.environ.get("XDG_DATA_HOME") or HOME / ".local" / "share") / "archentic"


VISION_TOML = Path(os.environ.get("ARCHENTIC_VISION_CONFIG") or config_dir() / "vision.toml")
MARKER = ".archentic-test"

# The test photos: (file name, EXIF DateTimeOriginal, colour). The first six are Christmas 2025.
PHOTOS = [
    ("DSC01201.jpg", "2025:12:24 16:05:12", "#b03a2e"),
    ("DSC01202.jpg", "2025:12:24 19:41:03", "#1e8449"),
    ("DSC01203.jpg", "2025:12:25 00:15:44", "#2e86c1"),
    ("DSC01204.jpg", "2025:12:25 12:30:00", "#d4ac0d"),
    ("DSC01205.jpg", "2025:12:26 10:02:27", "#7d3c98"),
    ("DSC01206.jpg", "2025:12:26 23:58:59", "#ca6f1e"),
    # decoys: the day before and after, the 24th of other months, last year in summer
    ("DSC01190.jpg", "2025:12:23 21:10:00", "#566573"),
    ("DSC01210.jpg", "2025:12:27 00:00:01", "#566573"),
    ("DSC01120.jpg", "2025:11:24 15:00:00", "#566573"),
    ("DSC00840.jpg", "2025:07:25 11:11:11", "#566573"),
]
CHRISTMAS = 6


def fail(msg: str) -> None:
    print(msg)
    sys.exit(1)


def documents_dir() -> Path:
    env = os.environ.get("ARCHENTIC_DOCUMENTS_DIR")
    return Path(env) if env else data_dir() / "documents"


# ---- the letter --------------------------------------------------------------------------------

MONTHS = ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September",
          "Oktober", "November", "Dezember"]


def german_date(d: dt.date) -> str:
    return f"{d.day}. {MONTHS[d.month - 1]} {d.year}"


def font(kind: str) -> str | None:
    try:
        out = subprocess.run(["fc-match", "-f", "%{file}", kind], capture_output=True, text=True, timeout=10)
        path = out.stdout.strip()
        return path if path and Path(path).is_file() else None
    except (OSError, subprocess.TimeoutExpired):
        return None


def letter(out: str) -> None:
    today = dt.date.today()
    # the 20th of the next month: always ahead, always "bis zum 20."
    due = (today.replace(day=1) + dt.timedelta(days=32)).replace(day=20)
    sender = "Krankenkasse Frankenland · Abteilung Beiträge · Postfach 12 34 · 90001 Nürnberg"
    address = "Frau\nEmma Beispiel\nLindenweg 3\n90402 Nürnberg"
    body = (
        "Ihre Rente: Bitte um Auskunft über Änderungen\n\n"
        "Sehr geehrte Frau Beispiel,\n\n"
        "für die Berechnung Ihrer Beiträge zur Kranken- und\n"
        "Pflegeversicherung benötigen wir Ihre Mithilfe.\n\n"
        f"Bitte teilen Sie uns bis zum {german_date(due)} mit, ob sich\n"
        "bei Ihrer Rente seit dem letzten Jahr etwas geändert hat,\n"
        "zum Beispiel die Höhe oder eine zusätzliche Rente.\n\n"
        "Hat sich nichts geändert, genügt eine kurze Nachricht.\n\n"
        "Mit freundlichen Grüßen\n\n"
        "Ihre Krankenkasse Frankenland"
    )
    cmd = ["magick", "-size", "1240x1754", "xc:#fbfaf6"]
    if f := font("serif"):
        cmd += ["-font", f]
    cmd += [
        "-fill", "#1f2a44", "-pointsize", "40", "-annotate", "+110+140", "Krankenkasse Frankenland",
        "-fill", "#333333", "-pointsize", "20", "-annotate", "+110+330", sender,
        "-pointsize", "30", "-annotate", "+110+400", address,
        "-annotate", "+800+620", f"Nürnberg, {german_date(today)}",
        "-pointsize", "31", "-annotate", "+110+720", body,
        # like a photo of a sheet on a table: a little turned, on a darker ground
        "-background", "#6b5b4b", "-rotate", "1.5", "-gravity", "center", "-extent", "1340x1840",
        "-resize", "1200x1600", "-quality", "88", out,
    ]
    r = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
    if r.returncode != 0 or not Path(out).is_file():
        fail(f"magick failed: {r.stderr.strip()[-300:]}")
    print(f"letter image {out} (due {due.isoformat()})")


# ---- vision.toml -------------------------------------------------------------------------------

def vision_on(image: str, state: str) -> None:
    st = Path(state)
    st.mkdir(parents=True, exist_ok=True)
    if not Path(image).is_absolute() or not Path(image).is_file():
        fail(f"test image {image} is not an existing absolute path")
    if VISION_TOML.exists():
        shutil.copy2(VISION_TOML, st / "vision.toml.orig")
        old = VISION_TOML.read_text()
    else:
        (st / "vision.toml.absent").write_text("")
        old = ""
    # test_image is a top-level key: first line; an earlier test_image line is dropped
    kept = [line for line in old.splitlines() if not line.strip().startswith("test_image")]
    VISION_TOML.parent.mkdir(parents=True, exist_ok=True)
    tmp = VISION_TOML.with_suffix(".toml.archentic-check")
    tmp.write_text(f"test_image = {json.dumps(image)}\n" + "".join(f"{line}\n" for line in kept))
    os.replace(tmp, VISION_TOML)
    print(f"{VISION_TOML}: test_image = {image}")


def vision_restore(state: str) -> None:
    st = Path(state)
    if (st / "vision.toml.orig").exists():
        shutil.copy2(st / "vision.toml.orig", VISION_TOML)
        print(f"{VISION_TOML} restored")
    elif (st / "vision.toml.absent").exists():
        VISION_TOML.unlink(missing_ok=True)
        print(f"{VISION_TOML} removed (there was none)")
    else:
        print("nothing to restore (vision-on did not run)")


# ---- photos with EXIF dates --------------------------------------------------------------------

def exif_segment(date: str) -> bytes:
    """An APP1 segment with IFD0 → Exif IFD → DateTimeOriginal (big endian TIFF)."""
    value = date.encode("ascii") + b"\0"
    assert len(value) == 20, date
    tiff = b"MM\x00\x2a" + struct.pack(">I", 8)
    exif_ifd = 8 + 2 + 12 + 4
    ifd0 = struct.pack(">H", 1) + struct.pack(">HHII", 0x8769, 4, 1, exif_ifd) + struct.pack(">I", 0)
    data_at = exif_ifd + 2 + 12 + 4
    ifd_exif = struct.pack(">H", 1) + struct.pack(">HHII", 0x9003, 2, 20, data_at) + struct.pack(">I", 0)
    payload = b"Exif\0\0" + tiff + ifd0 + ifd_exif + value
    return b"\xff\xe1" + struct.pack(">H", len(payload) + 2) + payload


def with_exif(jpeg: bytes, date: str) -> bytes:
    if jpeg[:2] != b"\xff\xd8":
        raise ValueError("not a JPEG")
    pos = 2
    # after APP0 (JFIF), if there is one
    if jpeg[2:4] == b"\xff\xe0":
        pos = 4 + struct.unpack(">H", jpeg[4:6])[0]
    return jpeg[:pos] + exif_segment(date) + jpeg[pos:]


def exif_date(data: bytes) -> str | None:
    """DateTimeOriginal of a JPEG, read the simple way (enough for our own files)."""
    i = data.find(b"Exif\0\0")
    if i < 0:
        return None
    tiff = data[i + 6:]
    e = ">" if tiff[:2] == b"MM" else "<"

    def entries(off: int):
        n = struct.unpack(e + "H", tiff[off:off + 2])[0]
        for k in range(n):
            yield struct.unpack(e + "HHII", tiff[off + 2 + 12 * k:off + 14 + 12 * k])

    ifd0 = struct.unpack(e + "I", tiff[4:8])[0]
    for tag, _t, _c, val in entries(ifd0):
        if tag == 0x8769:
            for tag2, _t2, count, val2 in entries(val):
                if tag2 == 0x9003:
                    return tiff[val2:val2 + count].rstrip(b"\0").decode("ascii")
    return None


def photos(dirname: str, listfile: str) -> None:
    d = Path(dirname)
    if d.exists():
        fail(f"{d} already exists; not touching it")
    made_parent = not d.parent.exists()
    d.mkdir(parents=True)
    (d / MARKER).write_text("made by checks/lib/fixtures.py photos; removed by photos-remove\n"
                            + ("made the parent directory\n" if made_parent else ""))
    made = []
    for i, (name, date, colour) in enumerate(PHOTOS):
        tmp = d / f".{name}.tmp"
        label = date[:10].replace(":", "-")
        cmd = ["magick", "-size", "480x320", f"xc:{colour}", "-fill", "white", "-pointsize", "40",
               "-gravity", "center", "-annotate", "+0+0", label, "-strip", "-quality", "85", f"jpg:{tmp}"]
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
        if r.returncode != 0:
            fail(f"magick failed: {r.stderr.strip()[-300:]}")
        (d / name).write_bytes(with_exif(tmp.read_bytes(), date))
        tmp.unlink()
        if i < CHRISTMAS:
            made.append(str(d / name))
    Path(listfile).write_text("".join(f"{p}\n" for p in made))
    print(f"{len(PHOTOS)} photos in {d}, {CHRISTMAS} of them from 24 to 26 Dec 2025")


def photos_remove(dirname: str) -> None:
    d = Path(dirname)
    if not d.exists():
        print(f"{d} does not exist")
        return
    if not (d / MARKER).exists():
        fail(f"{d} was not made by fixtures.py photos; not removing it")
    made_parent = "made the parent" in (d / MARKER).read_text()
    shutil.rmtree(d)
    print(f"removed {d}")
    if made_parent and d.parent.is_dir() and not any(d.parent.iterdir()):
        d.parent.rmdir()
        print(f"removed {d.parent} (made for the test, empty)")


# ---- documents ---------------------------------------------------------------------------------

def document_ids() -> set[str]:
    d = documents_dir()
    return {p.stem for p in d.glob("*.md")} if d.is_dir() else set()


def documents_save(state: str) -> None:
    Path(state).mkdir(parents=True, exist_ok=True)
    ids = sorted(document_ids())
    (Path(state) / "documents.json").write_text(json.dumps(ids))
    print(f"{len(ids)} document(s) in {documents_dir()}")


def new_ids(state: str) -> list[str]:
    f = Path(state) / "documents.json"
    if not f.exists():
        fail("documents-save did not run")
    return sorted(document_ids() - set(json.loads(f.read_text())))


def documents_new(state: str) -> None:
    for i in new_ids(state):
        print(documents_dir() / f"{i}.md")


def documents_remove_new(state: str) -> None:
    if not (Path(state) / "documents.json").exists():
        print("documents-save did not run, nothing to remove")
        return
    d = documents_dir()
    for i in new_ids(state):
        for p in d.glob(f"{i}.*"):
            if p.is_file() and p.stem == i:
                p.unlink()
                print(f"removed {p}")


def main(argv: list[str]) -> None:
    cmds = {
        ("letter", 1): letter,
        ("vision-on", 2): vision_on,
        ("vision-restore", 1): vision_restore,
        ("photos", 2): photos,
        ("photos-remove", 1): photos_remove,
        ("exif-date", 1): lambda f: print(exif_date(Path(f).read_bytes()) or fail("no EXIF date")),
        ("documents-save", 1): documents_save,
        ("documents-new", 1): documents_new,
        ("documents-remove-new", 1): documents_remove_new,
    }
    fn = cmds.get((argv[0], len(argv) - 1)) if argv else None
    if fn is None:
        print(__doc__)
        sys.exit(2)
    fn(*argv[1:])


if __name__ == "__main__":
    main(sys.argv[1:])
