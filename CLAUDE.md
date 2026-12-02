# archentic — notes for coding agents

archentic is a new interface for the whole computer: a layer of services on top of Linux that
lets a person talk to **Agent Archy** instead of operating programs. Read these first:

| Question | File |
|---|---|
| What is the goal? | `docs/VISION.md` (German) |
| What is built in which order, where are we? | `docs/PLAN.en.md` (English), `docs/PLAN.md` (German working copy) |
| How do we test whether it works? | `docs/EMMA-TEST.md`, `checks/` |
| What must a module bring? | `docs/MODULES.md` |
| Event protocol (single source of truth) | `crates/protocol/src/lib.rs`; regenerate with `cargo run -p archentic-protocol --bin protocol-gen` |

## Rules

1. Every module is its own service with its own systemd user unit (`PartOf=archentic.target`).
2. Code, identifiers, file names and comments in English. What Agent Archy says to the person
   stays in the person's language (German for now).
3. Every step of the plan ends with something a person can try, and is checked against the test
   requests in `docs/EMMA-TEST.md`; the result is written into the plan, even if it is bad.
4. Every manual test can also run automatically: `archyctl check --all`.
5. Every action of the agent passes the guardian in the core and is written to the action log.
6. Build: `cargo test --workspace`; thinker: `cd services/thinker-claude && uv run python -m unittest discover -s tests`.
   Install and start: `scripts/install.sh --start`.
