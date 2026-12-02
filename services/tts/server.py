"""OpenAI-kompatibler TTS-Server fuer Qwen3-TTS.

Endpunkte:
  POST /v1/audio/speech   wie bei OpenAI: {"model", "input", "voice", "response_format", "speed"}
                          zusaetzlich optional: "language", "instructions"
  GET  /v1/models
  GET  /v1/audio/voices
  GET  /health

Es laeuft immer nur eine Synthese gleichzeitig auf der GPU; weitere Anfragen warten.
Audio wird waehrend der Erzeugung gestreamt (ffmpeg wandelt das PCM in das Zielformat).
Konfiguration ueber Umgebungsvariablen, siehe .env.example.
"""

import logging
import os
import re
import subprocess
import threading
import time
from contextlib import asynccontextmanager

import numpy as np
import torch
import uvicorn
from fastapi import FastAPI, HTTPException, Request
from fastapi.responses import StreamingResponse
from pydantic import BaseModel, Field

MODEL_ID = os.environ.get("TTS_MODEL", "Qwen/Qwen3-TTS-12Hz-0.6B-CustomVoice")
DTYPE = os.environ.get("TTS_DTYPE", "bfloat16")
DEVICE = os.environ.get("TTS_DEVICE", "cuda")
HOST = os.environ.get("TTS_HOST", "127.0.0.1")
PORT = int(os.environ.get("TTS_PORT", "8880"))
DEFAULT_VOICE = os.environ.get("TTS_DEFAULT_VOICE", "ryan").lower()
DEFAULT_LANGUAGE = os.environ.get("TTS_DEFAULT_LANGUAGE", "auto").lower()
DEFAULT_FORMAT = os.environ.get("TTS_DEFAULT_FORMAT", "mp3").lower()
MAX_INPUT_CHARS = int(os.environ.get("TTS_MAX_INPUT_CHARS", "4096"))
MAX_WAITING = int(os.environ.get("TTS_MAX_WAITING", "8"))
REQUEST_TIMEOUT = int(os.environ.get("TTS_REQUEST_TIMEOUT", "600"))
# Holt der Client so lange nichts mehr ab, hat er aufgegeben: ffmpeg wird beendet und die GPU
# frei. Nur ein Netz unter ClosingStreamingResponse (das ein Auflegen sofort bemerkt).
STALL_TIMEOUT = float(os.environ.get("TTS_STALL_TIMEOUT", "10"))
API_KEY = os.environ.get("TTS_API_KEY", "")

SAMPLE_RATE = 24000
CHUNK_CHARS = 350  # lange Texte werden an Satzgrenzen in Stuecke dieser Groesse geteilt

# Zielformat -> (ffmpeg-Ausgabeargumente, Content-Type)
FORMATS = {
    "mp3": (["-c:a", "libmp3lame", "-b:a", "96k", "-f", "mp3"], "audio/mpeg"),
    "opus": (["-c:a", "libopus", "-b:a", "48k", "-f", "ogg"], "audio/ogg"),
    "aac": (["-c:a", "aac", "-b:a", "96k", "-f", "adts"], "audio/aac"),
    "flac": (["-c:a", "flac", "-f", "flac"], "audio/flac"),
    "wav": (["-c:a", "pcm_s16le", "-f", "wav"], "audio/wav"),
    "pcm": (["-c:a", "pcm_s16le", "-f", "s16le"], "audio/pcm"),
}

# Stimmennamen von OpenAI: Clients mit fester Stimmenliste bekommen die Standardstimme.
OPENAI_VOICES = {
    "alloy", "ash", "ballad", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer", "verse",
}

log = logging.getLogger("tts")
state = {"model": None, "voices": [], "languages": [], "loaded_at": None}
gpu_lock = threading.Lock()
waiting = 0
waiting_lock = threading.Lock()


def load_model():
    from faster_qwen3_tts import FasterQwen3TTS

    started = time.time()
    model = FasterQwen3TTS.from_pretrained(MODEL_ID, device=DEVICE, dtype=getattr(torch, DTYPE))
    inner = model.model  # Qwen3TTSModel aus dem qwen_tts-Paket
    state["voices"] = sorted(v.lower() for v in (inner.get_supported_speakers() or []))
    state["languages"] = sorted(v.lower() for v in (inner.get_supported_languages() or []))
    state["model"] = model
    if DEFAULT_VOICE not in state["voices"]:
        raise RuntimeError(f"TTS_DEFAULT_VOICE={DEFAULT_VOICE!r} gibt es nicht: {state['voices']}")
    # Einmal durchlaufen lassen: erfasst die CUDA-Graphen, damit die erste echte Anfrage schnell ist.
    for _ in model.generate_custom_voice_streaming(
        text="Bereit.", speaker=DEFAULT_VOICE, language=_model_language(DEFAULT_LANGUAGE)
    ):
        pass
    state["loaded_at"] = time.time()
    log.info("Modell %s geladen in %.1f s, Stimmen: %s", MODEL_ID, time.time() - started, state["voices"])


@asynccontextmanager
async def lifespan(app: FastAPI):
    load_model()
    yield


app = FastAPI(title="TTS-Server (Qwen3-TTS)", lifespan=lifespan)


class SpeechRequest(BaseModel):
    input: str
    model: str | None = None
    voice: str | None = None
    response_format: str | None = None
    speed: float = Field(default=1.0, ge=0.5, le=2.0)
    language: str | None = None       # Erweiterung: "german", "english", "auto", ...
    instructions: str | None = None   # Sprechanweisung, z.B. "ruhig und langsam"


def _model_language(name: str) -> str:
    return name.capitalize()  # das Modell erwartet "German", "English", "Auto"


def split_text(text: str) -> list[str]:
    """Teilt langen Text an Satzgrenzen in Stuecke von hoechstens CHUNK_CHARS Zeichen."""
    text = re.sub(r"\s+", " ", text).strip()
    if len(text) <= CHUNK_CHARS:
        return [text]
    parts, current = [], ""
    for sentence in re.split(r"(?<=[.!?;:…])\s+", text):
        while len(sentence) > CHUNK_CHARS:  # ein einzelner sehr langer Satz: an Leerzeichen teilen
            cut = sentence.rfind(" ", 0, CHUNK_CHARS)
            cut = cut if cut > 0 else CHUNK_CHARS
            if current:
                parts.append(current)
                current = ""
            parts.append(sentence[:cut])
            sentence = sentence[cut:].strip()
        if current and len(current) + 1 + len(sentence) > CHUNK_CHARS:
            parts.append(current)
            current = sentence
        else:
            current = f"{current} {sentence}".strip()
    if current:
        parts.append(current)
    return parts


def pcm_chunks(text: str, voice: str, language: str, instruct: str | None):
    """Erzeugt das Audio stueckweise als 16-Bit-PCM (24 kHz, mono)."""
    model = state["model"]
    for part in split_text(text):
        for chunk, sample_rate, _info in model.generate_custom_voice_streaming(
            text=part, speaker=voice, language=_model_language(language), instruct=instruct
        ):
            if sample_rate != SAMPLE_RATE:
                raise RuntimeError(f"unerwartete Abtastrate {sample_rate}")
            samples = np.clip(np.asarray(chunk, dtype=np.float32), -1.0, 1.0)
            yield (samples * 32767.0).astype("<i2").tobytes()


def check_auth(request: Request):
    if API_KEY and request.headers.get("authorization", "") != f"Bearer {API_KEY}":
        raise HTTPException(401, "API-Key fehlt oder ist falsch")


@app.get("/health")
def health():
    return {
        "status": "ok",
        "model": MODEL_ID,
        "device": DEVICE,
        "busy": gpu_lock.locked(),
        "waiting": waiting,
        "vram_mib": torch.cuda.memory_reserved() // 2**20 if DEVICE.startswith("cuda") else None,
    }


@app.get("/v1/models")
def models(request: Request):
    check_auth(request)
    created = int(state["loaded_at"] or 0)
    ids = ["qwen3-tts", "tts-1", "tts-1-hd", MODEL_ID]
    return {"object": "list", "data": [{"id": i, "object": "model", "created": created, "owned_by": "local"} for i in ids]}


@app.get("/v1/audio/voices")
def voices(request: Request):
    check_auth(request)
    return {"voices": state["voices"], "default": DEFAULT_VOICE, "languages": state["languages"]}


@app.post("/v1/audio/speech")
def speech(body: SpeechRequest, request: Request):
    global waiting
    check_auth(request)

    text = body.input.strip()
    if not text:
        raise HTTPException(400, "input ist leer")
    if len(text) > MAX_INPUT_CHARS:
        raise HTTPException(400, f"input ist laenger als {MAX_INPUT_CHARS} Zeichen")

    fmt = (body.response_format or DEFAULT_FORMAT).lower()
    if fmt not in FORMATS:
        raise HTTPException(400, f"response_format {fmt!r} gibt es nicht. Moeglich: {sorted(FORMATS)}")

    voice = (body.voice or DEFAULT_VOICE).lower()
    if voice in OPENAI_VOICES:
        voice = DEFAULT_VOICE
    if voice not in state["voices"]:
        raise HTTPException(400, f"voice {voice!r} gibt es nicht. Moeglich: {state['voices']}")

    language = (body.language or DEFAULT_LANGUAGE).lower()
    if language not in state["languages"]:
        raise HTTPException(400, f"language {language!r} gibt es nicht. Moeglich: {state['languages']}")

    # Warteschlange: eine Synthese nach der anderen.
    with waiting_lock:
        if waiting >= MAX_WAITING:
            raise HTTPException(429, "zu viele wartende Anfragen")
        waiting += 1
    try:
        got_lock = gpu_lock.acquire(timeout=REQUEST_TIMEOUT)
    finally:
        with waiting_lock:
            waiting -= 1
    if not got_lock:
        raise HTTPException(503, "Zeitueberschreitung beim Warten auf die GPU")

    started = time.time()
    try:
        source = pcm_chunks(text, voice, language, body.instructions)
        first = next(source)  # Fehler der Synthese fallen hier auf, bevor die Antwort beginnt
        out_args, content_type = FORMATS[fmt]
        filters = ["-filter:a", f"atempo={body.speed}"] if body.speed != 1.0 else []
        ffmpeg = subprocess.Popen(
            ["ffmpeg", "-hide_banner", "-loglevel", "error", "-f", "s16le", "-ar", str(SAMPLE_RATE),
             "-ac", "1", "-i", "pipe:0", *filters, *out_args, "pipe:1"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        )
    except Exception as exc:
        gpu_lock.release()
        log.exception("Synthese fehlgeschlagen")
        raise HTTPException(500, f"Synthese fehlgeschlagen: {exc}") from exc

    def feed():
        """Schreibt das PCM nach ffmpeg und gibt am Ende die GPU frei."""
        try:
            ffmpeg.stdin.write(first)
            for chunk in source:
                ffmpeg.stdin.write(chunk)
        except (BrokenPipeError, ValueError):
            pass  # Client hat abgebrochen, ffmpeg wurde beendet
        except Exception:
            log.exception("Synthese waehrend des Streams fehlgeschlagen")
        finally:
            source.close()
            try:
                ffmpeg.stdin.close()
            except OSError:
                pass
            gpu_lock.release()
            log.info("%d Zeichen, Stimme %s, %s, %.2f s", len(text), voice, fmt, time.time() - started)

    # Sicherheitsnetz: haengt eine Anfrage, wird ffmpeg beendet und die GPU dadurch wieder frei.
    watchdog = threading.Timer(REQUEST_TIMEOUT, ffmpeg.kill)
    watchdog.daemon = True
    watchdog.start()
    threading.Thread(target=feed, daemon=True).start()

    # Wie lange der Client schon nichts mehr abholt (nicht: wie lange ffmpeg nichts liefert).
    reader = {"in_read": False, "last": time.monotonic(), "done": False}

    def stall_guard():
        while not reader["done"]:
            time.sleep(1)
            if not reader["in_read"] and time.monotonic() - reader["last"] > STALL_TIMEOUT:
                log.warning("Client holt seit %.0f s nichts mehr ab, Stream abgebrochen", STALL_TIMEOUT)
                ffmpeg.kill()
                return

    threading.Thread(target=stall_guard, daemon=True).start()

    def stop():
        reader["done"] = True
        watchdog.cancel()
        ffmpeg.kill()
        ffmpeg.wait()

    def body_iter():
        try:
            while True:
                reader["in_read"] = True
                data = ffmpeg.stdout.read(8192)
                reader["in_read"] = False
                reader["last"] = time.monotonic()
                if not data:
                    break
                yield data
        finally:
            stop()

    return ClosingStreamingResponse(body_iter(), on_close=stop, media_type=content_type)


class ClosingStreamingResponse(StreamingResponse):
    """Ruft `on_close` auf, sobald die Antwort endet, auch wenn der Client mittendrin auflegt.

    Starlette schliesst den Stream dann nicht selbst (ClientDisconnect), der Generator bliebe bis
    zur naechsten Speicherbereinigung offen und mit ihm ffmpeg und die GPU-Sperre."""

    def __init__(self, content, on_close, **kwargs):
        super().__init__(content, **kwargs)
        self.on_close = on_close

    async def __call__(self, scope, receive, send):
        try:
            await super().__call__(scope, receive, send)
        finally:
            self.on_close()


if __name__ == "__main__":
    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(name)s: %(message)s")
    uvicorn.run(app, host=HOST, port=PORT, log_level="info")
