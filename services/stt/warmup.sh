#!/bin/sh
# Warm up whisper-server: the first request after start compiles GPU shaders (~7 s).
# Waits until the port answers, then sends one second of silence.
dir=$(dirname "$(readlink -f "$0")")
for _ in $(seq 1 60); do
  curl -sf -o /dev/null http://127.0.0.1:8881/ && break
  sleep 0.5
done
curl -s -o /dev/null http://127.0.0.1:8881/v1/audio/transcriptions -F file=@"$dir/warmup.wav" -F model=whisper-1
exit 0
