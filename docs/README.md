# archentic documentation

archentic is a voice-first interface layer on Linux: you talk to **Agent Archy**, and she
operates the machine for you. These pages describe what exists in the code today.

## Pages

| Page | What it covers |
|---|---|
| [overview](overview.md) | What archentic is and is not, who it is for, the core principles, a glossary and the current status |
| [features](features.md) | What Agent Archy can do today, with example sentences |
| [architecture](architecture.md) | The services (core, thinker, surfaces, senses, capabilities), the event protocol and what happens in one turn |
| [security](security.md) | The guardian, risk classes, the rules and their stages, the never-list, the search sandbox, snapshots and undo, lanes, foreign text, and what leaves the machine |
| [configuration](configuration.md) | Settings files under `~/.config/archentic/`, the example configs in `config/`, personas, lanes, the cockpit and the task list |
| [operations](operations.md) | Installing, starting and stopping, `archyctl`, logs, data directories, the test instance and checks |
| [extending](extending.md) | Writing your own capability module, check or skill; the module contract (unit, manifest, interfaces, risk classes) in English |
| [project/](project/) | The vision, the roadmap and the design contracts each part was built from (partly in German) |

## Suggested reading order

1. **[overview](overview.md)**: start here. The glossary explains the terms the other pages use.
2. **[features](features.md)**: what it does, before how it does it.
3. **[architecture](architecture.md)**: how the pieces fit together.
4. **[security](security.md)**: read this before you run archentic anywhere you care about.
5. **[operations](operations.md)** and **[configuration](configuration.md)**: when you want to
   install, run or tune it.
6. **[extending](extending.md)**: when you want to add a capability of your own.
7. **[project/](project/)**: for the long-term picture and the reasons behind the decisions.

The [README](../README.md) in the repository root has the short version, with pictures.
