# archentic — notes for coding agents

archentic is a new interface for the whole computer: a layer of services on top of Linux that
lets a person talk to **Agent Archy** instead of operating programs. Read these first:

| Question | File |
|---|---|
| What is the goal? | `docs/project/VISION.md` (German) |
| What is built in which order, where are we? | `docs/project/PLAN.en.md` (English roadmap, as of 2026-12-18; the working plan is kept by the maintainer outside this repo, see `docs/project/README.md`); contracts per step in `docs/project/contracts/` |
| How do we test whether it works? | `docs/project/EMMA-TEST.md`, `checks/` |
| What must a module bring? | `docs/MODULES.md` (contract, German), `docs/extending.md` (walk-through) |
| What does the code do today? | `docs/` (start with `docs/README.md`) |
| Event protocol (single source of truth) | `crates/protocol/src/lib.rs`; regenerate with `cargo run -p archentic-protocol --bin protocol-gen` |

## Rules

1. Every module is its own service with its own systemd user unit (`PartOf=archentic.target`).
2. Code, identifiers, file names and comments in English. What Agent Archy says to the person
   stays in the person's language (German for now).
3. Every step of the plan ends with something a person can try, and is checked against the test
   requests in `docs/project/EMMA-TEST.md`; the result is written into the plan, even if it is bad.
4. Every manual test can also run automatically: `archyctl check --all`.
5. Every action of the agent passes the guardian in the core and is written to the action log.
   The guardian's rules are one table (`crates/core/src/rules.rs`); the hook for Claude Code and the
   generated rule texts come from the same table. See `docs/security.md`.
6. Build: `cargo test --workspace`; thinker: `cd services/thinker-claude && uv run python -m unittest discover -s tests`.
   Install and start: `scripts/install.sh --start`.
7. Code, comments and generated texts name no person. How the person is called comes from
   `person_name` in `core.toml`; test data is invented (`checks/fixtures/`).
8. Nothing personal in this repo: no names, home paths, tailnet names or addresses. Before the first
   commit link the check: `ln -s ../../scripts/check-private.sh .git/hooks/pre-commit`.
