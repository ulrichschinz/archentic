# TTS-Dienst auf `machine` von einem anderen Rechner nutzen

Auf dem Rechner `machine` läuft ein Text-to-Speech-Dienst (Modell Qwen3-TTS). Er verhält sich wie
die OpenAI-Sprach-API und ist **nur im Tailnet** erreichbar.

| | |
|---|---|
| Adresse | `https://<machine>.<tailnet>.ts.net` |
| OpenAI-`base_url` | `https://<machine>.<tailnet>.ts.net/v1` |
| API-Key | keiner nötig (Tools, die einen verlangen: beliebigen Wert eintragen) |
| Modellname | `qwen3-tts` (auch `tts-1` und `tts-1-hd` werden angenommen) |

## Voraussetzungen

1. Der Rechner ist im selben Tailnet angemeldet (`tailscale status` zeigt `machine-1`).
2. `curl` ist vorhanden. Zum Abspielen: `mpv` oder `ffplay` (Linux/macOS), auf macOS reicht auch das eingebaute `afplay`.

Verbindung prüfen:

```sh
curl https://<machine>.<tailnet>.ts.net/health
# → {"status":"ok", ...}
```

Kommt keine Antwort: Tailscale auf diesem Rechner prüfen; `machine` muss eingeschaltet sein.
Nach einem Neustart von `machine` braucht der Dienst etwa eine halbe Minute, bis das Modell geladen ist.

## Schnelltest

```sh
curl -s https://<machine>.<tailnet>.ts.net/v1/audio/speech \
  -H 'Content-Type: application/json' \
  -d '{"model":"qwen3-tts","input":"Hallo, das ist ein Test."}' \
  -o test.mp3
mpv test.mp3        # macOS: afplay test.mp3
```

## Die Schnittstelle

`POST /v1/audio/speech` mit JSON, Antwort ist die Audiodatei (wird schon während der Erzeugung gestreamt).

| Feld | Pflicht | Bedeutung | Standard |
|---|---|---|---|
| `input` | ja | der Text, höchstens 4096 Zeichen | |
| `model` | nein | wird nicht ausgewertet, z.B. `qwen3-tts` | |
| `voice` | nein | Stimme, siehe unten | `ryan` |
| `response_format` | nein | `mp3`, `opus`, `aac`, `flac`, `wav`, `pcm` (16 Bit, 24 kHz, mono) | `mp3` |
| `speed` | nein | Tempo von `0.5` bis `2.0` | `1.0` |
| `language` | nein | `auto`, `german`, `english`, `french`, `italian`, `spanish`, `portuguese`, `russian`, `chinese`, `japanese`, `korean` | `auto` |
| `instructions` | nein | Sprechanweisung, z.B. `"ruhig und langsam"` | |

**Stimmen:** `aiden`, `dylan`, `eric`, `ono_anna`, `ryan`, `serena`, `sohee`, `uncle_fu`, `vivian`.
Alle sprechen Deutsch und Englisch. OpenAI-Stimmennamen wie `alloy` oder `nova` werden angenommen und
auf die Standardstimme umgeleitet.

Weitere Endpunkte: `GET /v1/audio/voices` (Stimmen und Sprachen), `GET /v1/models`, `GET /health`.

**Verhalten:** Es läuft immer nur eine Anfrage auf der GPU, weitere warten in der Reihe (bei mehr als
8 wartenden kommt HTTP 429). Ein kurzer Satz dauert etwa 1,5 s, der erste Ton kommt nach etwa 0,4 s.
Lange Texte brauchen ungefähr 40 % ihrer Sprechdauer. Fehler kommen als JSON `{"detail": "..."}` mit HTTP 400.

## Kommandozeile: `say-remote`

Das Skript unten als `~/.local/bin/say-remote` speichern und mit `chmod +x ~/.local/bin/say-remote`
ausführbar machen (`~/.local/bin` muss im `PATH` liegen). Es braucht `curl` und `python3`.

```sh
say-remote "Hallo Welt"
echo "Text aus einer Pipe" | say-remote
say-remote -v vivian -l german -s 1.2 "Etwas schneller, andere Stimme"
say-remote -o datei.mp3 "In eine Datei speichern statt abspielen"
```

```sh
#!/bin/sh
# say-remote — Text ueber den TTS-Server auf `machine` vorlesen lassen (Tailnet noetig).
#
#   say-remote "Hallo Welt"
#   echo "Text aus einer Pipe" | say-remote
#   say-remote -v vivian -l german -s 1.2 "Etwas schneller, andere Stimme"
#   say-remote -o datei.mp3 "In eine Datei speichern statt abspielen"
#
# Umgebungsvariablen: TTS_URL (Standard: https://<machine>.<tailnet>.ts.net), TTS_API_KEY
# Braucht: curl, python3 (fuers JSON) und zum Abspielen mpv, ffplay oder afplay (macOS).
set -eu

url="${TTS_URL:-https://<machine>.<tailnet>.ts.net}"
voice="" lang="" speed="1.0" out=""

while getopts "v:l:s:o:h" opt; do
    case "$opt" in
        v) voice="$OPTARG" ;;
        l) lang="$OPTARG" ;;
        s) speed="$OPTARG" ;;
        o) out="$OPTARG" ;;
        *) sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 1 ;;
    esac
done
shift $((OPTIND - 1))

if [ $# -gt 0 ]; then text="$*"; else text="$(cat)"; fi
[ -n "$text" ] || { echo "say-remote: kein Text" >&2; exit 1; }

json="$(TEXT="$text" VOICE="$voice" LANG_="$lang" SPEED="$speed" python3 -c '
import json, os
d = {"model": "qwen3-tts", "input": os.environ["TEXT"], "speed": float(os.environ["SPEED"]), "response_format": "mp3"}
if os.environ["VOICE"]: d["voice"] = os.environ["VOICE"]
if os.environ["LANG_"]: d["language"] = os.environ["LANG_"]
print(json.dumps(d))')"

fetch() {
    curl -sS --fail-with-body "$url/v1/audio/speech" \
        -H "Content-Type: application/json" \
        ${TTS_API_KEY:+-H "Authorization: Bearer $TTS_API_KEY"} \
        -d "$json" "$@"
}

if [ -n "$out" ]; then
    fetch -o "$out"
elif command -v mpv >/dev/null 2>&1; then
    fetch | mpv --no-terminal --no-video -            # spielt schon waehrend der Erzeugung
elif command -v ffplay >/dev/null 2>&1; then
    fetch | ffplay -nodisp -autoexit -loglevel error -
else
    tmp="$(mktemp "${TMPDIR:-/tmp}/say-remote.XXXXXX")"
    trap 'rm -f "$tmp"' EXIT
    fetch -o "$tmp"
    afplay "$tmp"
fi
```

## In eigenen Programmen (OpenAI-SDK)

```python
from openai import OpenAI

client = OpenAI(base_url="https://<machine>.<tailnet>.ts.net/v1", api_key="unused")
with client.audio.speech.with_streaming_response.create(
    model="qwen3-tts", voice="ryan", input="Hallo aus Python."
) as response:
    response.stream_to_file("hallo.mp3")
```

Viele Tools lassen sich genauso umstellen: als OpenAI-kompatiblen TTS-Anbieter die `base_url` oben
eintragen, Modell `qwen3-tts`, Stimme aus der Liste.

## Hinweise

- Der Gerätename `machine-1` kann sich noch in `machine` ändern. Dann lautet die Adresse
  `https://<machine>.<tailnet>.ts.net`; für `say-remote` lässt sie sich mit der Umgebungsvariable `TTS_URL` setzen.
- Wird später ein API-Key eingeführt: `export TTS_API_KEY=...` (für `say-remote`) bzw. Header
  `Authorization: Bearer <key>`.
- Die Texte gehen nur über das Tailnet an `machine` und werden dort nicht gespeichert.
