# Step 3 — trials a and b (shell)

Date: 2026-12-01. Machine `machine`: Hyprland (live session), two 1920x1080 outputs (HDMI-A-1,
DP-2, scale 1), NVIDIA RTX 4060 with the proprietary driver 620.73.04. System libraries: gtk4
4.24.2, gtk4-layer-shell 1.3.0, webkitgtk-6.0 2.54.3. Crates: gtk4 0.11.5, gtk4-layer-shell
0.9.0, webkit6 0.6.1. All numbers from debug builds (`target/debug`); the Rust part is tiny, the
memory belongs to the C libraries and the driver, so a release build changes little.

## Programs

| Program | What it does |
|---|---|
| `trial-overlay` (`src/bin/trial-overlay.rs`) | Strip at the bottom edge: layer `Overlay`, anchored bottom/left/right, 48 px, `rgba(16,18,28,0.78)`, text „Agent Archy hört zu …“, keyboard mode `None`, exclusive zone 0 |
| `trial-webview` (`src/bin/trial-webview.rs`) | Centered 900x600 layer surface (layer `Overlay`, no anchors, keyboard mode `None`), WebKit web view with background rgba 0, inline German letter card with buttons „Ja“/„Nein“. Clicks go through the script message handler `archy` and are printed as `message: ja` |
| `scripts/measure-webview.sh <label> <outdir>` | Runs `trial-webview --seconds 7 --autoclick ja` under the current env, takes 3 screenshots of the focused output 300 ms apart, records layer presence, RSS of the process tree, GPU memory per process |

Both take `--seconds N` (quit after N s). `trial-webview --autoclick ja|nein` clicks the button
from JavaScript after the first frame, so the message path can be tested without moving the
person's mouse.

## Link order (gtk4-layer-shell before libwayland-client)

gtk4-layer-shell shims libwayland-client entry points and must come first in the symbol lookup
order. With these crates it holds without LD_PRELOAD or extra link args:
`libgtk4-layer-shell.so.0` is a **direct** DT_NEEDED entry of both binaries (via
`gtk4-layer-shell-sys` / pkg-config), while libwayland-client is only an **indirect** dependency
(through libgtk-4 and libwebkitgtk-6.0). The dynamic loader builds the scope breadth-first, so all
direct dependencies precede it (`ldd`: layer-shell at position 8, wayland-client at 50 for
`trial-webview`). Because a later dependency that links libwayland-client directly could break this
silently, `archentic_shell::ensure_layer_shell_linked()` walks the loaded libraries
(`dl_iterate_phdr`) at start and exits with code 2 and a hint if the order is wrong. Keep that call
in the real shell.

## Trial a — overlay: works

- `hyprctl layers`: `namespace archentic-trial-overlay`, level 3 (overlay), `xywh 1920 1032 1920 48`
  on DP-2 (the focused output).
- Screenshot: strip visible at the bottom edge above the terminal window, text centered and
  readable, the window border underneath shines through (semi-transparent as intended).
- Keyboard focus: the active window address was the same before and while the strip was shown.
- Time from process start to `present()`: 151–157 ms; to the first painted frame: 161–171 ms.
- Memory: RSS 130 MiB; GPU 5 MiB (`nvidia-smi`, process type C+G).

## Trial b — web card in the overlay: works with the defaults

Each run: one process start, screenshots at ~3.5 s, three shots 300 ms apart. „First frame“ is
measured from process start to the second `requestAnimationFrame` after the HTML loaded (reported
through the message handler), so it is an upper bound for „card can be on screen“, not a
photon-level measurement. RSS = UI process + WebKitWebProcess + WebKitNetworkProcess + bwrap and
xdg-dbus-proxy of the sandbox. GPU = `nvidia-smi` process table (`--query-compute-apps` only
lists the UI process, which is C+G; the web process is a pure G client and appears only in the
plain table).

| Env | Card correct? | First frame | RSS total (UI proc) | GPU UI + web proc | Click → Rust |
|---|---|---|---|---|---|
| (none, cold first run) | yes | 528 ms | 730 MiB (314) | 21 + 37 MiB | yes |
| (none) | yes | 419 ms | 622 MiB (265) | 21 + 37 MiB | yes |
| `WEBKIT_DISABLE_DMABUF_RENDERER=1` | yes | 266 ms | 546 MiB (250) | 19 + 0 MiB | yes |
| `WEBKIT_DISABLE_COMPOSITING_MODE=1` | **no — nothing visible** (2 of 2 runs) | 384 ms | 613 MiB | 21 + 37 MiB | yes |
| `WEBKIT_DISABLE_COMPOSITING_MODE=1` + `GSK_RENDERER=cairo` | **no — nothing visible** | — | — | — | yes |
| `WEBKIT_DISABLE_COMPOSITING_MODE=1` + `WEBKIT_DISABLE_DMABUF_RENDERER=1` | yes | 271 ms | 548 MiB | — | yes |
| `GSK_RENDERER=ngl` (GTK 4.24 warns: renamed to `gl`) | yes | 451 ms | 644 MiB | 13 + 37 MiB | yes |
| `GSK_RENDERER=gl` | yes | 413 ms | 578 MiB (224) | 13 + 37 MiB | yes |
| `GSK_RENDERER=vulkan` (GTK's default since 4.16; same GPU figures as no env) | yes | 432 ms | 620 MiB | 21 + 37 MiB | yes |
| `GSK_RENDERER=cairo` | yes | 409 ms | 588 MiB (234) | 5 + 37 MiB | yes |

Visual correctness: the card region (840x540 around the card) was compared pixel by pixel
(`magick compare -metric AE -fuzz 3%`) against the first default screenshot. All „yes“ runs are
identical (0 px) or differ only by anti-aliasing (20–900 px of 450 000), and the three shots of
each run are identical to each other, so no flicker in these samples. Looked at by eye: card
centered on the output, rounded corners transparent (the page behind shows in the corners, no
black or white rectangle), text and buttons crisp, German umlauts correct. With
`WEBKIT_DISABLE_COMPOSITING_MODE=1` alone the layer surface exists and JavaScript runs (clicks
arrive in Rust) but the screen shows only the window behind — the surface stays fully
transparent. This used to be a common NVIDIA workaround; on WebKitGTK 2.54 it is harmful on its
own.

Not tested: a real pointer click (would have moved the person's mouse; the JS click exercises the same
message path), scrolling/animation smoothness over minutes, the HDMI output, suspend/resume.

## Recommendation

Decision 7 stays as it is. GTK4 + layer-shell from Rust works under Hyprland without tricks, and
WebKitGTK 6 renders a transparent card on the NVIDIA card with the **default settings** (GSK
renderer chosen by GTK, i.e. vulkan; DMA-BUF renderer on): correct picture, first frame ~0.4 s after process start,
click messages arrive in Rust.

For the real shell:
- Run without workarounds by default. Never set `WEBKIT_DISABLE_COMPOSITING_MODE=1` on its own.
- Keep `WEBKIT_DISABLE_DMABUF_RENDERER=1` as the documented fallback if NVIDIA problems show up
  later (blank/flickering card, crashes after driver updates): it rendered correctly, was faster
  to first frame (266 ms vs ~420 ms) and used less memory, at the cost of rendering web content
  without the GPU (fine for cards, maybe not for video or heavy animation).
- Start the web view once and keep it (hidden) instead of creating it per card: the start costs
  ~0.4 s and ~350 MiB for the WebKit processes. Changing the content of a running view is cheap.
- Memory is the price of decision 7: ~550–620 MiB RSS for shell + WebKit processes (shared
  libraries counted per process, so the real extra is lower), 13–58 MiB GPU. Acceptable on this
  machine; the strip alone (trial a) costs 130 MiB / 5 MiB.
