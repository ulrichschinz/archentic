//! Trial b (step 3): a WebKitGTK 6 web view inside a layer-shell overlay.
//!
//! A centered panel of about 900x600 on layer `Overlay`, fully transparent around a
//! web card (the web view's background is rgba 0, the card has rounded corners and a
//! shadow, so the corners show whether transparency works). The card is a German
//! letter-like card with two big buttons "Ja" / "Nein"; a click is sent to Rust
//! through the script message handler `archy` and printed on stdout.
//!
//! Run: `cargo run -p archentic-shell --bin trial-webview [-- --seconds N] [--autoclick ja]`
//! `--autoclick ja|nein` clicks the button from JavaScript after the first frame
//! (tests the message path without moving the person's mouse).
//! Timing lines go to stderr; button messages go to stdout as `message: <text>`.

use std::cell::Cell;
use std::time::Instant;

use archentic_shell::{arg_value, ensure_layer_shell_linked, parse_seconds, quit_after, rss_kib};
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use webkit6::prelude::*;

const CSS: &str = r#"
window.archy-panel, window.archy-panel > * {
    background: none;
    background-color: transparent;
}
"#;

const CARD_HTML: &str = r#"<!doctype html>
<html lang="de">
<head>
<meta charset="utf-8">
<style>
  html, body { margin: 0; height: 100%; background: transparent; }
  body {
    display: flex; align-items: center; justify-content: center;
    font-family: "Inter", "Noto Sans", sans-serif;
  }
  .card {
    box-sizing: border-box;
    width: 820px; min-height: 520px;
    padding: 44px 52px 36px;
    border-radius: 28px;
    background: #fbf7ee;
    color: #1d1b17;
    box-shadow: 0 18px 40px rgba(0,0,0,0.45);
    display: flex; flex-direction: column;
  }
  .from { font-size: 15px; color: #7a705f; letter-spacing: 0.04em; text-transform: uppercase; }
  h1 { font-size: 34px; margin: 10px 0 18px; font-weight: 650; }
  p { font-size: 21px; line-height: 1.5; margin: 0 0 14px; }
  .actions { margin-top: auto; display: flex; gap: 24px; }
  button {
    flex: 1; font: inherit; font-size: 28px; font-weight: 650;
    padding: 22px 0; border: none; border-radius: 18px; cursor: pointer;
  }
  #yes { background: #2f6b3a; color: #fff; }
  #no { background: #e6dfd0; color: #1d1b17; }
  button:active { transform: scale(0.98); }
</style>
</head>
<body>
  <div class="card">
    <div class="from">Brief von der Stadtwerke-Kundenstelle</div>
    <h1>Ihre Abschlagszahlung ändert sich</h1>
    <p>Ab Januar zahlen Sie im Monat 62 Euro statt bisher 58 Euro für Strom.</p>
    <p>Der Grund ist der höhere Verbrauch im letzten Jahr. Sie müssen nichts tun –
       der Betrag wird wie bisher abgebucht.</p>
    <p>Soll ich mir das merken und Sie im Januar daran erinnern?</p>
    <div class="actions">
      <button id="yes" onclick="send('ja')">Ja</button>
      <button id="no" onclick="send('nein')">Nein</button>
    </div>
  </div>
<script>
  function send(answer) { window.webkit.messageHandlers.archy.postMessage(answer); }
  const AUTOCLICK = "__AUTOCLICK__";
  requestAnimationFrame(() => requestAnimationFrame(() => {
    window.webkit.messageHandlers.archy.postMessage("first-frame " + performance.now().toFixed(0));
    if (AUTOCLICK === "ja") document.getElementById("yes").click();
    if (AUTOCLICK === "nein") document.getElementById("no").click();
  }));
</script>
</body>
</html>"#;

fn main() -> glib::ExitCode {
    let started = Instant::now();
    ensure_layer_shell_linked();
    let seconds = parse_seconds();
    let autoclick = arg_value("autoclick");

    eprintln!(
        "env: GSK_RENDERER={:?} WEBKIT_DISABLE_DMABUF_RENDERER={:?} WEBKIT_DISABLE_COMPOSITING_MODE={:?}",
        std::env::var("GSK_RENDERER").ok(),
        std::env::var("WEBKIT_DISABLE_DMABUF_RENDERER").ok(),
        std::env::var("WEBKIT_DISABLE_COMPOSITING_MODE").ok(),
    );

    let app = gtk4::Application::builder()
        .application_id("dev.archentic.TrialWebview")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_activate(move |app| {
        let display = gdk::Display::default().expect("no display");
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(CSS);
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let window = gtk4::ApplicationWindow::new(app);
        window.add_css_class("archy-panel");
        window.set_decorated(false);
        window.init_layer_shell();
        window.set_namespace(Some("archentic-trial-webview"));
        window.set_layer(Layer::Overlay);
        // No anchors: the compositor centers the surface on the output.
        window.set_exclusive_zone(0);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_default_size(900, 600);

        let content = webkit6::UserContentManager::new();
        let first_frame_seen = Cell::new(false);
        content.connect_script_message_received(Some("archy"), move |_, value| {
            let text = value.to_str().to_string();
            if text.starts_with("first-frame") {
                if !first_frame_seen.replace(true) {
                    eprintln!(
                        "first frame (rAF x2 after load) after {} ms; {}",
                        started.elapsed().as_millis(),
                        text
                    );
                }
                return;
            }
            println!("message: {text}");
            eprintln!("message after {} ms", started.elapsed().as_millis());
        });
        assert!(content.register_script_message_handler("archy", None));

        let webview = webkit6::WebView::builder()
            .user_content_manager(&content)
            .build();
        webview.set_background_color(&gdk::RGBA::new(0.0, 0.0, 0.0, 0.0));
        webview.set_hexpand(true);
        webview.set_vexpand(true);

        webview.connect_load_changed(move |_, event| {
            eprintln!(
                "load {:?} after {} ms",
                event,
                started.elapsed().as_millis()
            );
        });
        webview.connect_web_process_terminated(|_, reason| {
            eprintln!("web process terminated: {reason:?}");
        });

        let html = CARD_HTML.replace("__AUTOCLICK__", autoclick.as_deref().unwrap_or(""));
        webview.load_html(&html, None);
        window.set_child(Some(&webview));
        window.present();
        eprintln!(
            "window presented after {} ms",
            started.elapsed().as_millis()
        );

        // Memory of the UI process (the web process is measured from outside).
        let pid = std::process::id();
        glib::timeout_add_local_once(std::time::Duration::from_secs(3), move || {
            if let Some(kib) = rss_kib(pid) {
                eprintln!("ui process rss after 3 s: {} MiB", kib / 1024);
            }
        });

        if let Some(s) = seconds {
            quit_after(app, s);
        }
    });

    app.run_with_args::<&str>(&[])
}
