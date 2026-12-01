//! Trial a (step 3): a GTK4 layer-shell overlay from Rust under Hyprland.
//!
//! A narrow strip at the bottom edge, above all windows (layer `Overlay`), anchored
//! bottom/left/right, about 48 px high, semi-transparent dark background, showing
//! "Agent Archy hört zu …". It never takes keyboard focus and reserves no space
//! (exclusive zone 0), so windows below keep their size.
//!
//! Run: `cargo run -p archentic-shell --bin trial-overlay [-- --seconds N]`
//! Without `--seconds` it runs until closed (Ctrl+C).

use std::time::Instant;

use archentic_shell::{ensure_layer_shell_linked, parse_seconds, quit_after};
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

const CSS: &str = r#"
window.archy-strip {
    background-color: rgba(16, 18, 28, 0.78);
}
label.archy-text {
    color: #f2efe6;
    font-size: 17px;
    font-weight: 500;
    letter-spacing: 0.02em;
}
"#;

fn main() -> glib::ExitCode {
    let started = Instant::now();
    ensure_layer_shell_linked();
    let seconds = parse_seconds();

    let app = gtk4::Application::builder()
        .application_id("dev.archentic.TrialOverlay")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_activate(move |app| {
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(CSS);
        gtk4::style_context_add_provider_for_display(
            &gdk::Display::default().expect("no display"),
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let window = gtk4::ApplicationWindow::new(app);
        window.add_css_class("archy-strip");
        window.set_decorated(false);

        if !gtk4_layer_shell::is_supported() {
            eprintln!("layer-shell is not supported by this compositor");
            app.quit();
            return;
        }
        window.init_layer_shell();
        window.set_namespace(Some("archentic-trial-overlay"));
        window.set_layer(Layer::Overlay);
        window.set_anchor(Edge::Bottom, true);
        window.set_anchor(Edge::Left, true);
        window.set_anchor(Edge::Right, true);
        window.set_anchor(Edge::Top, false);
        window.set_exclusive_zone(0);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_default_size(-1, 48);

        let label = gtk4::Label::new(Some("Agent Archy hört zu …"));
        label.add_css_class("archy-text");
        label.set_valign(gtk4::Align::Center);
        label.set_halign(gtk4::Align::Center);
        window.set_child(Some(&label));

        // Report the time to the first frame drawn by GTK.
        let frame_clock_hooked = std::cell::Cell::new(false);
        window.connect_map(move |w| {
            if frame_clock_hooked.replace(true) {
                return;
            }
            if let Some(clock) = w.frame_clock() {
                let id = std::cell::RefCell::new(None);
                let id = std::rc::Rc::new(id);
                let id2 = id.clone();
                let handler = clock.connect_after_paint(move |clock| {
                    eprintln!("first paint after {} ms", started.elapsed().as_millis());
                    if let Some(h) = id2.borrow_mut().take() {
                        clock.disconnect(h);
                    }
                });
                *id.borrow_mut() = Some(handler);
            }
        });

        window.present();
        eprintln!(
            "overlay presented after {} ms",
            started.elapsed().as_millis()
        );
        if let Some(s) = seconds {
            quit_after(app, s);
        }
    });

    app.run_with_args::<&str>(&[])
}
