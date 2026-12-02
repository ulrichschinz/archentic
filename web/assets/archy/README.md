# Agent Archy — small state pictures

160×160 PNG with rounded corners, made from the image series by `scripts/make-archy-assets.sh`
(in the public repo: the full-size pictures are in `assets/archy/`). The shell embeds them
(`include_bytes!` in `crates/shell/src/figure.rs`) and shows one at the left of the strip; the
stage page may use the same files.

| File | State of Agent Archy |
|---|---|
| `archy-03-listening.png` | listening |
| `archy-04-thinking.png` | thinking, working |
| `archy-05-done.png` | answer done |
| `archy-06-cannot.png` | error, can't do that |
| `archy-07-guardian.png` | asks before an action (guardian) |

The images were generated with AI from text descriptions only — no photograph of a real person
was used as a model. Purely AI-generated images may not be protected by copyright in many
jurisdictions. As far as any rights exist in them, these pictures are **not** under the AGPL of
the code but under
[Creative Commons Attribution 4.0 International (CC BY 4.0)](https://creativecommons.org/licenses/by/4.0/),
like the pictures in `assets/archy/`. Attribution:
*"Agent Archy — archentic, github.com/ulrichschinz/archentic"*.
