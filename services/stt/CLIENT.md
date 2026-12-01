# STT-Dienst auf `machine` von einem anderen Rechner nutzen

Auf dem Rechner `machine` läuft ein Speech-to-Text-Dienst (whisper.cpp, Modell Whisper
`large-v3-turbo`, auf der Grafikkarte per Vulkan). Er verhält sich wie die OpenAI-Transkriptions-API
und ist **nur im Tailnet** erreichbar.

| | |
|---|---|
| Adresse | `https://<machine>.<tailnet>.ts.net:8444` |
| OpenAI-`base_url` | `https://<machine>.<tailnet>.ts.net:8444/v1` |
| API-Key | keiner nötig (Tools, die einen verlangen: beliebigen Wert eintragen) |
| Modellname | beliebig, z. B. `whisper-1` (es gibt nur ein Modell) |
| Sprache | fest Deutsch (`--language de` am Server); Feld `language` in der Anfrage überschreibt das |

## Schnelltest

```sh
curl -s https://<machine>.<tailnet>.ts.net:8444/v1/audio/transcriptions \
  -F file=@aufnahme.wav -F model=whisper-1
# → {"text":" Wie spät ist es in New York?\n"}
```

Angenommen werden alle Formate, die `ffmpeg` lesen kann (WAV, MP3, OGG, M4A …); der Server wandelt
selbst um. Am schnellsten ist WAV mit 16 kHz, mono.

Weitere Felder (Multipart-Form): `response_format` (`json`, `text`, `srt`, `vtt`, `verbose_json`),
`language`, `temperature`, `prompt`.

## Python (OpenAI-SDK)

```python
from openai import OpenAI
client = OpenAI(base_url="https://<machine>.<tailnet>.ts.net:8444/v1", api_key="egal")
with open("aufnahme.wav", "rb") as f:
    print(client.audio.transcriptions.create(model="whisper-1", file=f).text)
```

## voxtype auf einem anderen Rechner

```toml
[whisper]
mode = "remote"
remote_endpoint = "https://<machine>.<tailnet>.ts.net:8444"
remote_model = "whisper-1"
```

## Tempo

Ein kurzer Satz braucht etwa 0,2 s (gemessen 2026-12-01, auf `machine` selbst und über das
Tailnet). Die erste Anfrage nach einem Start des Dienstes übersetzt die GPU-Shader und dauert etwa
7 s; der Dienst schickt deshalb beim Start selbst eine Probe (`warmup.sh`).
