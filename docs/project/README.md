# Planning documents

These files are the design history of archentic: what it should become, in which order it is
built, and the working agreements each part was built against. They are kept as they were written,
so most of them are in **German**; the roadmap also exists in English. For a description of what
the code does *today*, read the [documentation](../README.md) instead.

**Since 2026-12-18** the plan is no longer kept in this repository. The maintainer plans in a private
workspace; this folder shows the roadmap and decisions as of that day. What stays here and keeps
growing: the contracts for new steps (`contracts/`), the test requests (`EMMA-TEST.md`) and the
technical documentation one folder up.

| File | What it is |
|---|---|
| [VISION.md](VISION.md) (German) | The picture we are aiming at: a new interface for the whole computer, the principles behind it, and the places where the picture still wobbles |
| [PLAN.en.md](PLAN.en.md) | The roadmap in English: 19 steps in four stages (step 9, the phone as a second surface, was struck in December 2026 and becomes an app in a separate project), every decision with its reasons, and what was measured after each step. Starts with a German–English glossary |
| [PLAN.md](PLAN.md) (German) | The same roadmap, the working copy that is updated first |
| [EMMA-TEST.md](EMMA-TEST.md) (German) | The list of everyday requests a person without any technical background should be able to get done by just talking. The automated scenario checks in [`checks/`](../../checks/) come from this list |
| [contracts/](contracts/) (German) | One contract per step: what the parts (core, thinker, surfaces, capabilities) agreed on before it was built, so several people or agents could build them in parallel |

## The contracts

| Contract | Step |
|---|---|
| [step3-contract.md](contracts/step3-contract.md) | Step 3: the skeleton (core, thinker, command line, event protocol) |
| [step4-contract.md](contracts/step4-contract.md) | Step 4: speaking and hearing the answer (audio, strip) |
| [step5-contract.md](contracts/step5-contract.md) | Step 5: acting with a free hand (guardian, risk classes, snapshots, desktop capability) |
| [step6-contract.md](contracts/step6-contract.md) | Step 6: the thing in the middle (stage, camera, files, documents) |
| [step7-contract.md](contracts/step7-contract.md) | Step 7: handing over, memory, personas, notices, the nightly dream |
| [step7b-contract.md](contracts/step7b-contract.md) | Addendum 7b: parallel background runs, visible limits, lanes, fresh sessions, the shared brain export |
| [stufe0-contract.md](contracts/stufe0-contract.md) | Interlude "level 0": a test instance separate from the real conversation, with invented test data |
| [tempo-contract.md](contracts/tempo-contract.md) | Interlude "tempo": measuring speed, one sentence before any tool, a lean setup, instructions as skills |
| [test-brain.md](contracts/test-brain.md) | The invented cockpit of the test instance (`checks/fixtures/brain/`): what is in it and the rule that every person, company and number in it is made up |

Step 8 (the shared cockpit, the Mappe, one set of rules for all agents) and its addenda 8e and 8f
have no contract here: that one was written against the author's own folder of notes and stays
private. What was built is described in [features](../features.md) and [security](../security.md),
and step by step in the roadmap. Code comments that name `contracts/step8-contract.md` point to
that private file.

The binding rules for modules are not here but in [`docs/MODULES.md`](../MODULES.md), because the
code refers to that file directly.

Paths in these files were written for the author's working repository. Where they pointed to
another planning document, the public export rewrites them to the paths above; a few mention notes
that are not part of the public repository.
