//! The big surface in the middle (step 6, "shell v1: die große Fläche"): the GTK side of
//! [`archentic_shell::stage`].
//!
//! One layer-shell window (namespace `archentic-stage`, layer `Overlay`, anchored to all four
//! edges with margins that leave 80 % of the output, keyboard mode `None`, exclusive zone 0) with
//! one WebKit web view that is created once and kept (about 600 MB, trial b), loading the stage
//! page at start. Showing and hiding only maps and unmaps the window.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use archentic_shell::stage::{
    FALLBACK_AFTER_MS, PageMessage, StageDisplay, margins, parse_page_message, wants_keyboard,
};
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use webkit6::prelude::*;

use crate::STAGE_NAMESPACE;

pub struct StageSurface {
    window: gtk4::ApplicationWindow,
    webview: webkit6::WebView,
    display: RefCell<StageDisplay>,
    url: String,
    /// The last load of the page failed (core not up yet, web process gone): load again before
    /// showing.
    load_failed: Cell<bool>,
    browser_fallback: bool,
    /// Size of the output the margins were computed for.
    output: Cell<(i32, i32)>,
    /// `--snapshot-dir`: pictures of the surface (`stage-<n>.png`) after the page placed its
    /// cards, rendered by GTK (works on a locked screen too).
    snapshot_dir: Option<PathBuf>,
    snapshots: Cell<u32>,
}

impl StageSurface {
    pub fn new(
        app: &gtk4::Application,
        url: String,
        browser_fallback: bool,
        snapshot_dir: Option<PathBuf>,
    ) -> Rc<Self> {
        let window = gtk4::ApplicationWindow::new(app);
        window.add_css_class("archy-stage");
        window.set_decorated(false);
        window.init_layer_shell();
        window.set_namespace(Some(STAGE_NAMESPACE));
        window.set_layer(Layer::Overlay);
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(0);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_focusable(false);
        // No monitor set: the compositor puts it on the focused output, like the strip. Until we
        // know which one, size the margins for the first output.
        let first = first_monitor_size().unwrap_or((1920, 1080));

        let content = webkit6::UserContentManager::new();
        let webview = webkit6::WebView::builder()
            .user_content_manager(&content)
            .build();
        webview.set_background_color(&gdk::RGBA::new(0.0, 0.0, 0.0, 0.0));
        webview.set_hexpand(true);
        webview.set_vexpand(true);
        webview.set_focusable(false);
        window.set_child(Some(&webview));

        let this = Rc::new(Self {
            window,
            webview,
            display: RefCell::new(StageDisplay::new()),
            url,
            load_failed: Cell::new(false),
            browser_fallback,
            output: Cell::new((0, 0)),
            snapshot_dir,
            snapshots: Cell::new(0),
        });
        this.set_output_size(first);

        // Until the page reports its cards the whole surface takes clicks (set after realize).
        let s = this.clone();
        this.window
            .connect_realize(move |_| s.update_input_region());
        let s = this.clone();
        this.window.connect_map(move |_| {
            let s2 = s.clone();
            glib::timeout_add_local_once(Duration::from_millis(50), move || s2.on_mapped());
        });
        // a new size (other output, compositor configure): new region
        let s = Rc::downgrade(&this);
        this.window.connect_default_height_notify(move |_| {
            if let Some(s) = s.upgrade() {
                s.update_input_region();
            }
        });

        let s = Rc::downgrade(&this);
        content.connect_script_message_received(Some("archy"), move |_, value| {
            let Some(s) = s.upgrade() else { return };
            let json = value
                .to_json(0)
                .map(|j| j.to_string())
                .unwrap_or_else(|| value.to_str().to_string());
            match parse_page_message(&json) {
                PageMessage::CardsRect(rects) => {
                    let text: Vec<String> = rects
                        .iter()
                        .map(|r| format!("{:.0},{:.0} {:.0}×{:.0}", r.x, r.y, r.width, r.height))
                        .collect();
                    eprintln!("archentic-shell: stage cards at [{}]", text.join("; "));
                    s.display.borrow_mut().on_cards_rect(rects);
                    s.update_input_region();
                    s.snapshot_later();
                }
                PageMessage::Other(text) => {
                    eprintln!("archentic-shell: stage page says {text}");
                }
            }
        });
        if !content.register_script_message_handler("archy", None) {
            eprintln!("archentic-shell: cannot register the message handler of the stage page");
        }

        let s = Rc::downgrade(&this);
        this.webview.connect_load_changed(move |_, event| {
            if event == webkit6::LoadEvent::Started
                && let Some(s) = s.upgrade()
            {
                s.load_failed.set(false);
            }
        });
        let s = Rc::downgrade(&this);
        this.webview.connect_load_failed(move |_, _, uri, error| {
            eprintln!("archentic-shell: stage page {uri} did not load: {error}");
            if let Some(s) = s.upgrade() {
                s.load_failed.set(true);
            }
            false
        });
        let s = Rc::downgrade(&this);
        this.webview
            .connect_web_process_terminated(move |_, reason| {
                eprintln!("archentic-shell: web process of the stage ended ({reason:?})");
                if let Some(s) = s.upgrade() {
                    s.load_failed.set(true);
                    if s.display.borrow().visible() {
                        s.load();
                    }
                }
            });

        this.load();
        this
    }

    fn load(&self) {
        eprintln!("archentic-shell: stage page {}", self.url);
        self.load_failed.set(false);
        self.webview.load_uri(&self.url);
    }

    /// A `stage` event from the core.
    pub fn on_stage(self: &Rc<Self>, list: &[protocol::Card], seq: u64) {
        let cards = list.len();
        // step 8: the Mappe's keys (← ↑ →) after a click into the card; otherwise no keyboard
        let (mode, focus) = if wants_keyboard(list) {
            (KeyboardMode::OnDemand, true)
        } else {
            (KeyboardMode::None, false)
        };
        if self.window.keyboard_mode() != mode {
            self.window.set_keyboard_mode(mode);
            self.window.set_focusable(focus);
            self.webview.set_focusable(focus);
        }
        let changed = self.display.borrow_mut().on_stage(cards, seq);
        if self.load_failed.get() {
            self.load();
        } else if cards > 0 {
            // the page has its own connection; after a core restart its retry timer may be held
            // back while the view was hidden: connect now, so the cards appear with the surface
            self.nudge_page();
        }
        if changed {
            self.apply_visibility();
        }
    }

    /// Let the page connect to the core at once if it has no connection.
    fn nudge_page(&self) {
        self.webview.evaluate_javascript(
            "window.archyStage?.reconnectNow?.()",
            None,
            None,
            None::<&gtk4::gio::Cancellable>,
            |_| {},
        );
    }

    /// The connection to the core is gone.
    pub fn on_disconnected(self: &Rc<Self>) {
        if self.display.borrow_mut().on_disconnected() {
            self.apply_visibility();
        }
    }

    fn apply_visibility(self: &Rc<Self>) {
        let show = self.display.borrow().visible();
        eprintln!(
            "archentic-shell: stage {} ({} cards)",
            if show { "shown" } else { "hidden" },
            self.display.borrow().cards()
        );
        if show {
            self.window.present();
            self.check_fallback_later();
            self.snapshot_later();
        } else {
            self.window.set_visible(false);
        }
    }

    /// After the surface is on screen: margins for the output it landed on.
    fn on_mapped(&self) {
        if let Some(surface) = self.window.surface()
            && let Some(monitor) =
                gdk::Display::default().and_then(|d| d.monitor_at_surface(&surface))
        {
            let g = monitor.geometry();
            self.set_output_size((g.width(), g.height()));
        }
        self.update_input_region();
        // what the page reported while hidden may be stale: let it measure again (the page
        // reports `cards_rect` on `resize`, and connects at once if it lost the core)
        self.webview.evaluate_javascript(
            "window.dispatchEvent(new Event('resize'))",
            None,
            None,
            None::<&gtk4::gio::Cancellable>,
            |_| {},
        );
    }

    fn set_output_size(&self, size: (i32, i32)) {
        if self.output.get() == size {
            return;
        }
        self.output.set(size);
        let (h, v) = margins(size.0, size.1);
        self.window.set_margin(Edge::Left, h);
        self.window.set_margin(Edge::Right, h);
        self.window.set_margin(Edge::Top, v);
        self.window.set_margin(Edge::Bottom, v);
        // the compositor sends the new size; the region follows
        let w = self.window.clone();
        glib::timeout_add_local_once(Duration::from_millis(100), move || {
            w.queue_resize();
        });
    }

    /// Clicks only where the page's cards are (or everywhere until the page has reported).
    pub fn update_input_region(&self) {
        let Some(surface) = self.window.surface() else {
            return;
        };
        let (w, h) = match (self.window.width(), self.window.height()) {
            // not laid out yet: at most the output
            (w, h) if w <= 0 || h <= 0 => self.output.get(),
            size => size,
        };
        let zoom = self.webview.zoom_level();
        let region = gtk4::cairo::Region::create();
        for r in self.display.borrow().input_region(zoom, w, h) {
            let _ = region
                .union_rectangle(&gtk4::cairo::RectangleInt::new(r.x, r.y, r.width, r.height));
        }
        surface.set_input_region(Some(&region));
    }

    /// `--snapshot-dir`: a picture of the surface in a moment (the page needs a frame or two).
    fn snapshot_later(self: &Rc<Self>) {
        let Some(dir) = self.snapshot_dir.clone() else {
            return;
        };
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(700), move || {
            let Some(s) = weak.upgrade() else { return };
            if !s.window.is_visible() {
                return;
            }
            let n = s.snapshots.get() + 1;
            s.snapshots.set(n);
            let path = dir.join(format!("stage-{n:02}.png"));
            match s.snapshot_png(&path) {
                Ok(()) => eprintln!("archentic-shell: snapshot {}", path.display()),
                Err(e) => eprintln!("archentic-shell: stage snapshot failed: {e}"),
            }
        });
    }

    fn snapshot_png(&self, path: &std::path::Path) -> Result<(), String> {
        let w = &self.window;
        let (width, height) = (w.width(), w.height());
        let paintable = gtk4::WidgetPaintable::new(Some(w));
        let snap = gtk4::Snapshot::new();
        paintable.snapshot(&snap, width as f64, height as f64);
        let node = snap
            .to_node()
            .ok_or_else(|| format!("nothing drawn ({width}×{height})"))?;
        let renderer = w.native().and_then(|n| n.renderer()).ok_or("no renderer")?;
        renderer
            .render_texture(&node, None)
            .save_to_png(path)
            .map_err(|e| e.to_string())
    }

    /// [`FALLBACK_AFTER_MS`] after showing: if the compositor has not mapped the surface, open
    /// the page in the browser instead (once per showing) and say so in the journal.
    fn check_fallback_later(self: &Rc<Self>) {
        if !self.browser_fallback {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(FALLBACK_AFTER_MS), move || {
            let Some(s) = weak.upgrade() else { return };
            let mapped = s.window.is_mapped();
            if !s.display.borrow_mut().browser_fallback_due(mapped) {
                return;
            }
            eprintln!(
                "archentic-shell: the stage surface did not appear on screen; opening {} in \
                 the browser instead",
                s.url
            );
            if let Err(e) = std::process::Command::new("xdg-open").arg(&s.url).spawn() {
                eprintln!("archentic-shell: xdg-open failed: {e}");
            }
        });
    }
}

fn first_monitor_size() -> Option<(i32, i32)> {
    let display = gdk::Display::default()?;
    let monitors = display.monitors();
    let m = monitors.item(0)?.downcast::<gdk::Monitor>().ok()?;
    let g = m.geometry();
    Some((g.width(), g.height()))
}
