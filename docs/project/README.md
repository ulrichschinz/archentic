# Planning documents

These files are the design history of archentic: what it should become, in which order it is
built, and the working agreements each part was built against. They are kept as they were written,
so most of them are in **German**; the roadmap also exists in English. For a description of what
the code does *today*, read the [documentation](../README.md) instead.

| File | What it is |
|---|---|
| [VISION.md](VISION.md) (German) | The picture we are aiming at: a new interface for the whole computer, the principles behind it, and the places where the picture still wobbles |
| [PLAN.en.md](PLAN.en.md) | The roadmap in English: 19 steps in four stages, every decision with its reasons, and what was measured after each step. Starts with a German–English glossary |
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

The binding rules for modules are not here but in [`docs/MODULES.md`](../MODULES.md), because the
code refers to that file directly.

Paths in these files were written for the author's working repository. Where they pointed to
another planning document, the public export rewrites them to the paths above; a few mention notes
that are not part of the public repository.
