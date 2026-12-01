# Test requests (`checks/`)

Every request from `docs/EMMA-TEST.md` that a person tries by hand can also be run automatically
(decision 14 in `docs/PLAN.en.md`). One file per request: `checks/<ID>.toml`, e.g. `E1.toml`.

```sh
archyctl check E1              # run one check
archyctl check E1 U1           # several
archyctl check --all           # every *.toml in this directory
archyctl check E1 --runs 5     # repeat, then print min · median · max timings per ask
archyctl check --dir other/ X  # check files from another directory
```

Each ask is sent to the core as text with `source: "check"` (as if typed), archyctl waits for the
`done` of its own turn and evaluates the expectations. Per ask it prints one line:

```
  PASS  E1#1  first 1.12 s  total 4.80 s  0.0130 $  Wie spät ist es in New York?  → In New York ist es …
        - reason   (only on FAIL, one line per failed expectation)
```

and at the end `N passed, M failed · cost … $`. Exit code 0 only if every ask passed (1 if any
failed, 2 if the files could not be read or the core was not reachable).

Every ask is appended as one JSON line to `~/.local/share/archentic/checks.jsonl`
(`$XDG_DATA_HOME/archentic/checks.jsonl`):

```json
{"ts":"2026-12-01T20:15:03.120+01:00","id":"E1","ask":1,"run":1,"text":"Wie spät ist es in New York?",
 "answer":"…","pass":true,"failures":[],
 "timings":{"to_thinker_ms":1,"first_text_ms":1120,"total_ms":4800},
 "local_first_text_ms":1125,"local_total_ms":4806,"cost_usd":0.013,"turn_id":"…","cancelled":false}
```

`timings` are the core's numbers (from receiving `ask`); `local_*` are archyctl's own (from sending
`ask`), used when no `done` arrived.

## Where archyctl looks for the files

`--dir`, else `$ARCHENTIC_CHECKS`, else a `checks/` directory (with `.toml` files) in the current
directory or one of its parents, else the `checks/` of the repository archyctl was built from.

## Format

```toml
id = "E1"                 # required, must match the file name
title = "Zuhören, antworten, Tempo"   # required
from_step = 3             # plan step from which on it should pass (information only)
source = "check"          # how asks are tagged: "check" (default), "text" or "voice"
note = "…"                # free text

# Defaults for every ask below (an ask's own value wins):
max_first_text_ms = 4000
max_total_ms = 30000
timeout_ms = 120000       # archyctl gives up and sends cancel (default 120000)

[[ask]]                   # one or more
text = "Wie spät ist es in New York?"   # what the person says
note = "…"
expect_any  = ['\d{1,2}:\d{2}', '\b\d{1,2}\s*Uhr\b']  # at least one must match
expect_all  = []                                      # every one must match
expect_none = ['\*\*']                                # none may match
max_first_text_ms = 4000  # ask received → first text (core's measurement)
max_total_ms = 30000      # ask received → done
timeout_ms = 60000
```

Expectations are regular expressions (Rust `regex` syntax) matched **case-insensitively**
anywhere in the complete answer (`done.text`). Use TOML literal strings (`'…'`) so backslashes
need no escaping. Unknown keys are an error, so typos do not silently disable a check.

An ask also fails, independent of the expectations, when the core reports an `error` for the turn,
the turn was cancelled or timed out, no `done` arrived, or the answer is empty. If
`max_first_text_ms` is set and no text arrived at all, that fails too.

## Limits of regular expressions

A regex checks the *shape* of an answer, not whether it is true. `E1` accepts any answer to
"Wie spät ist es in New York?" that names a time (8:15, 14 Uhr, drei Uhr, halb neun, Viertel nach
zehn); whether the time is right is checked by hand (`TZ=America/New_York date`). For the weather
it accepts any answer that talks about actual weather (Grad, Sonne, Regen, Wolken, Wind, …) and
rejects answers that only say Agent Archy cannot look it up. Checks that need real judgement can
later get an expectation kind that asks a model; that is not built yet.
