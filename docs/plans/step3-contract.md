# Schritt 3 — Vertrag zwischen den Teilen (Arbeitsgrundlage)

_Angelegt 2026-12-01 vor dem Bau von Schritt 3. Hält fest, worauf sich `core`, `thinker-claude`,
`archyctl`, die Units und die Proben verlassen. Der Text ist deutsch, alle Namen im Code englisch._

## Ereignisse

Die Typen stehen in `crates/protocol/src/lib.rs` (einzige Quelle). JSON-Schema:
`crates/protocol/schema/events.schema.json`, TypeScript: `web/src/protocol/`. Neu erzeugen mit
`cargo run -p archentic-protocol --bin protocol-gen`. Änderungen am Protokoll nur dort, danach neu
erzeugen.

Jede Nachricht ist ein JSON-Objekt `{"v":0,"ts_ms":…,"type":"…", …}`.

## Adressen und Pfade

| Was | Wo |
|---|---|
| Ereignisse per WebSocket | `ws://127.0.0.1:8890/events` (ein JSON-Objekt je Text-Frame) |
| Ereignisse per Unix-Socket | `$XDG_RUNTIME_DIR/archentic/core.sock` (ein JSON-Objekt je Zeile) |
| Eigene MCP-Werkzeuge des Kerns | `http://127.0.0.1:8890/mcp` (MCP „streamable HTTP“, Crate `rmcp`), Servername beim Denker `archentic` |
| Einstellungen | `~/.config/archentic/` (`core.toml`, `thinker-claude.toml`; fehlen sie, gelten Standardwerte) |
| Daten des Menschen | `~/.local/share/archentic/` |
| Protokoll (action log) | `~/.local/share/archentic/action-log.jsonl`, eine `ActionEntry` je Zeile |
| Gesprächsverlauf | `~/.local/share/archentic/conversation.jsonl` (jede Runde: Frage, Antwort, Zeiten, Kosten) |
| Ergebnisse der Prüfungen | `~/.local/share/archentic/checks.jsonl` |
| Prüf-Anliegen | `checks/<ID>.toml` im Repo (z. B. `checks/E1.toml`) |
| Binärdateien | `~/.local/bin/archentic-core`, `~/.local/bin/archyctl` (über `scripts/install.sh`) |
| Units | Quelle `systemd/` im Repo, installiert nach `~/.config/systemd/user/`, Spiegel in `home/.config/systemd/user/` |

Port 8890 ist frei (8765 Präsentation, 8880 TTS, 8881 STT).

## Ablauf einer Runde

1. Client verbindet sich, schickt `hello {role, name}`, bekommt `welcome`.
2. Oberfläche schickt `ask {text, source, client_ref?}`.
3. Kern vergibt `turn_id` (UUID v4), sendet `understood` an **alle** Clients.
4. Ist kein Denker verbunden: `error {turn_id, message:"…kein Denker…"}` und `done` mit leerem Text.
   Läuft schon eine Runde: neue Frage wartet in einer Schlange (v0: eine nach der anderen).
5. Kern schickt `think {turn_id, text, context{now, timezone, source}}` an den Denker.
6. Denker schickt `think_delta` (Text Stück für Stück), `think_tool` (Werkzeug beginnt),
   `permission_request` (vor jedem Werkzeug, das `can_use_tool` erreicht).
7. Kern leitet weiter: `think_delta` → `say`, `think_tool` → `working` (in Klartext) und
   `action_logged`. `permission_request` → Wächter entscheidet → `permission_decision` an den
   Denker, Eintrag ins Protokoll, `action_logged` an alle.
8. Denker schickt `think_done {cost_usd, usage, session_id}`; Kern sendet `done` mit dem ganzen
   Text, `timings` (`to_thinker_ms`, `first_text_ms`, `total_ms`, alles ab Eingang von `ask`) und
   Kosten an alle, schreibt die Runde nach `conversation.jsonl` und eine Zeile ins Journal
   (`tracing`, z. B. `turn done turn_id=… first_text_ms=… total_ms=… cost_usd=…`).
9. `cancel` von einer Oberfläche → Kern schickt `interrupt` an den Denker; der antwortet mit
   `think_done {cancelled:true}`.

Der Kern sendet `understood`, `working`, `say`, `done`, `error`, `action_logged` an alle Clients mit
Rolle `surface`. `think`, `interrupt`, `permission_decision` gehen nur an den Denker.
Verbindet sich ein zweiter Denker, ersetzt er den ersten (der alte wird getrennt).

## Wächter v0 (Entscheidung 9)

Erlaubt fast alles. Abgelehnt wird nur die Nie-Liste: jede Werkzeug-Eingabe (als JSON-Text
durchsucht), die eine der Windows-Partitionen `/dev/nvme0n1p1`, `/dev/nvme0n1p3`, `/dev/nvme0n1p4`,
`/dev/nvme0n1p5`, die Platte `/dev/sda` (auch `sda1` …) oder einen Pfad mit `/secrets/` bzw. das
Verzeichnis `archentic/secrets` berührt. Alles wird protokolliert, auch Erlaubtes. Die Regeln liegen
im Code des Kerns (eigenes Modul `guardian.rs`), nicht im Prompt.

## Eigene MCP-Werkzeuge des Kerns (v0)

- `now` — aktuelles Datum, Uhrzeit, Wochentag und Zeitzone des Rechners; optional Parameter
  `timezone` (IANA, z. B. `America/New_York`) für die Uhrzeit dort. Damit beantwortet Agent Archy
  „Wie spät ist es in New York?“ ohne Web.
- `action_log` — die letzten N Einträge des Protokolls (für „Zeig mir, was du gemacht hast“).

Jeder Aufruf erzeugt einen Protokolleintrag `kind:"mcp"`.

## Denker `thinker-claude`

Python (uv) in `services/thinker-claude/`, Nachfolger von `kern/frage.py`. Hält einen
`ClaudeSDKClient` offen (eine Sitzung über viele Fragen), verbindet sich per WebSocket mit dem Kern
(mit Wiederverbindung alle 2 s), meldet sich mit `hello {role:"thinker", name:"thinker-claude"}`.
Werkzeuge von Claude Code bleiben an (Entscheidung 8); `can_use_tool` fragt den Kern per
`permission_request` und wartet auf `permission_decision`. MCP-Server `archentic` =
`{"type":"http","url":"http://127.0.0.1:8890/mcp"}`. Systemprompt nach `VISION.md`: Agent Archy,
deutsch, kurz, gesprochene Sprache, keine Formatierung; nutzt `mcp__archentic__now` für Zeitfragen.
Einstellungen (Modell, Arbeitsverzeichnis) aus `~/.config/archentic/thinker-claude.toml`.

## `archyctl`

- `archyctl status` — `status_request`, Ausgabe lesbar
- `archyctl ask "…"` — schickt `ask`, druckt `say` Stück für Stück, am Ende Zeiten und Kosten
  (auf stderr); `--json` druckt alle Ereignisse roh
- `archyctl watch` — zeigt alle Ereignisse fortlaufend
- `archyctl check E1` / `check --all` — liest `checks/<ID>.toml`, spielt jede Frage als Text
  (`source: check`) durch, prüft die Erwartungen, schreibt `checks.jsonl`, Rückgabewert ≠ 0 bei
  Fehlschlag
- Verbindet sich standardmäßig über den Unix-Socket, `--ws` bzw. `ARCHENTIC_CORE` für WebSocket

## Units

`archentic.target` (WantedBy `default.target`) zieht `stt.service`, `tts.service`,
`archentic-core.service`, `archentic-thinker-claude.service` mit. Die eigenen Dienste:
`PartOf=archentic.target`, `Restart=always`, `RestartSec=2`. Der Denker startet nach dem Kern.
