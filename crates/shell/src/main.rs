//! `archentic-shell`: the strip at the bottom of the screen that shows what Agent Archy hears,
//! understood and answers (step 4, shell v0), asks before actions that need a yes (step 5) and
//! shows on a click what she did ("Was dahinter steckt").
//!
//! A GTK4 layer-shell surface (layer `Overlay`, anchored bottom/left/right, exclusive zone 0,
//! keyboard mode `None`), so it never takes the keyboard focus and never moves windows. Only the
//! text column in the middle takes pointer input (input region), the rest of the strip lets
//! clicks through. Hidden (window unmapped) while nothing is going on.
//!
//! The connection to the core runs in its own thread (see `net`), the display logic lives in
//! `display` (pure, unit-tested); this file only wires them to GTK. The text size follows
//! `text_scale` in `~/.config/archentic/shell.toml` (checked once a second).
//!
//! Endpoint: `--core <ws://…|unix:<path>>`, else `ARCHENTIC_CORE`, else
//! `ws://127.0.0.1:8890/events`. Settings: `--config <path>`, else `ARCHENTIC_SHELL_CONFIG`,
//! else `~/.config/archentic/shell.toml`. `--seconds N` quits after N s (unattended tests);
//! `--test-click yes|no|details` clicks "Ja", "Nein" or the strip by itself (through the same
//! GTK handlers as a pointer click) once there is something to click, for tests without a mouse;
//! `--snapshot-dir <dir>` writes a picture of the strip after every change (`strip-<n>.png`,
//! rendered by GTK itself, so it works on a locked screen too).
//!
//! Step 6 (shell v1): Agent Archy's figure at the left of the strip changes with the state, and a
//! second layer-shell surface in the middle of the focused output (`archentic-stage`, layer
//! `Overlay`, keyboard mode `None`, 80 % of width and height) holds one web view with the stage
//! page of the core (`<core>/stage/`, or `--stage-url`/`ARCHENTIC_STAGE_URL`). It is shown while
//! the stage has cards and takes clicks only where the page says its cards are (see `stage`). If
//! the compositor does not map it, the page is opened in the browser once per showing
//! (`xdg-open`; `--no-browser-fallback` turns that off). `--no-stage` leaves the surface out.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use archentic_shell::config::{ConfigWatcher, ShellConfig, config_path, css};
use archentic_shell::display::{
    Display, Face, Figure, Input, StatusKind, TEXT_DETAILS, TEXT_WAITING, View,
};
use archentic_shell::stage;

mod stage_surface;
use archentic_shell::{arg_value, ensure_layer_shell_linked, net, parse_seconds, quit_after};
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use protocol::Event;
use stage_surface::StageSurface;
const NAMESPACE: &str = "archentic-shell";
pub(crate) const STAGE_NAMESPACE: &str = "archentic-stage";
/// Size of Agent Archy's picture in the strip (px; the PNGs are 160 px for sharp scaling).
const FIGURE_PX: i32 = 76;
/// How often `shell.toml` is checked for a new `text_scale`.
const CONFIG_POLL: Duration = Duration::from_secs(1);

/// Pictures of personas by face and state (`None`: none could be made).
type FaceTextures = HashMap<(Face, Figure), Option<gdk::Texture>>;

/// Size of the circle texture (px; drawn larger than shown, like Archy's pictures).
const CIRCLE_PX: i32 = 160;

/// A circle with the persona's initial (step 7), as a texture.
fn circle_texture(letter: char, color: &str) -> Option<gdk::Texture> {
    match archentic_shell::figure::circle_pixels(letter, color, CIRCLE_PX) {
        Ok((pixels, stride)) => {
            // cairo ARGB32 is native-endian: BGRA in memory on little-endian machines
            let format = if cfg!(target_endian = "little") {
                gdk::MemoryFormat::B8g8r8a8Premultiplied
            } else {
                gdk::MemoryFormat::A8r8g8b8Premultiplied
            };
            Some(
                gdk::MemoryTexture::new(
                    CIRCLE_PX,
                    CIRCLE_PX,
                    format,
                    &glib::Bytes::from_owned(pixels),
                    stride,
                )
                .upcast(),
            )
        }
        Err(e) => {
            eprintln!("archentic-shell: circle for {letter}: {e}");
            None
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The GTK widgets of the strip (cloning shares them).
#[derive(Clone)]
struct Strip {
    window: gtk4::ApplicationWindow,
    content: gtk4::Box,
    figure: gtk4::Image,
    figures: Rc<HashMap<Figure, gdk::Texture>>,
    /// Pictures of other personas (step 7): their own files or the circle, made once.
    face_textures: Rc<RefCell<FaceTextures>>,
    shown_figure: Rc<RefCell<Option<(Face, Figure)>>>,
    status: gtk4::Label,
    question: gtk4::Label,
    answer: gtk4::Label,
    working: gtk4::Label,
    /// The quiet working sign (tempo part B): pulsing dots while no text has come.
    waiting: gtk4::Label,
    /// A limit Archy ran into (step 7b), with a brass border.
    limit: gtk4::Label,
    confirm_box: gtk4::Box,
    confirm_question: gtk4::Label,
    confirm_detail: gtk4::Label,
    yes: gtk4::Button,
    no: gtk4::Button,
    details_head: gtk4::Label,
    details: gtk4::Label,
    /// The input region last given to the surface (x, y, width, height), to set it only on change.
    input_rect: Cell<Option<(i32, i32, i32, i32)>>,
}

fn label(class: &str) -> gtk4::Label {
    let l = gtk4::Label::new(None);
    l.add_css_class(class);
    l.set_wrap(true);
    l.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    l.set_justify(gtk4::Justification::Center);
    l.set_halign(gtk4::Align::Center);
    // A readable column in the middle: at least 90, at most 115 characters wide.
    l.set_width_chars(90);
    l.set_max_width_chars(115);
    l.set_visible(false);
    l
}

/// A button that reacts to the pointer only: it never takes the keyboard focus.
fn button(text: &str, class: &str) -> gtk4::Button {
    let b = gtk4::Button::with_label(text);
    b.add_css_class("archy-button");
    b.add_css_class(class);
    b.set_focusable(false);
    b.set_focus_on_click(false);
    b.set_can_focus(false);
    b.set_valign(gtk4::Align::Center);
    b
}

impl Strip {
    fn new(app: &gtk4::Application) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.add_css_class("archy-strip");
        window.set_decorated(false);
        window.init_layer_shell();
        window.set_namespace(Some(NAMESPACE));
        window.set_layer(Layer::Overlay);
        window.set_anchor(Edge::Bottom, true);
        window.set_anchor(Edge::Left, true);
        window.set_anchor(Edge::Right, true);
        window.set_anchor(Edge::Top, false);
        window.set_exclusive_zone(0);
        window.set_keyboard_mode(KeyboardMode::None);
        window.set_focusable(false);
        // No monitor set: the compositor puts the surface on the focused output each time it is
        // mapped (Hyprland does).
        window.set_default_size(-1, 48);

        // Until the first layout nothing takes clicks; then only the text column (see
        // `update_input_region`).
        window.connect_realize(|w| {
            if let Some(surface) = w.surface() {
                surface.set_input_region(Some(&gtk4::cairo::Region::create()));
            }
        });

        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        content.add_css_class("archy-content");
        content.set_valign(gtk4::Align::Center);
        content.set_halign(gtk4::Align::Center);

        // the part a click opens and closes "Was dahinter steckt" on
        let text_box = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        let status = label("archy-status");
        let question = label("archy-question");
        let answer = label("archy-answer");
        let working = label("archy-working");
        let waiting = label("archy-waiting");
        waiting.set_text(TEXT_WAITING);
        waiting.update_property(&[gtk4::accessible::Property::Label("Agent Archy arbeitet")]);
        waiting.set_visible(false);
        let limit = label("archy-limit");
        let details_head = label("archy-details-head");
        let details = label("archy-details");
        details.set_justify(gtk4::Justification::Left);
        details.set_xalign(0.0);
        details.set_halign(gtk4::Align::Fill);
        text_box.append(&question);
        text_box.append(&status);
        text_box.append(&answer);
        text_box.append(&waiting);
        text_box.append(&working);
        text_box.append(&limit);
        text_box.append(&details_head);
        text_box.append(&details);

        // the question with "Ja" / "Nein"
        let confirm_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        confirm_box.add_css_class("archy-confirm");
        confirm_box.set_halign(gtk4::Align::Center);
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        row.set_halign(gtk4::Align::Center);
        let confirm_question = gtk4::Label::new(None);
        confirm_question.add_css_class("archy-confirm-question");
        confirm_question.set_wrap(true);
        confirm_question.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        confirm_question.set_max_width_chars(80);
        let yes = button("Ja", "archy-yes");
        let no = button("Nein", "archy-no");
        row.append(&confirm_question);
        row.append(&yes);
        row.append(&no);
        let confirm_detail = label("archy-confirm-detail");
        confirm_box.append(&row);
        confirm_box.append(&confirm_detail);
        confirm_box.set_visible(false);

        content.append(&text_box);
        content.append(&confirm_box);

        // Agent Archy at the left, the text in the middle of the screen
        let figures: HashMap<Figure, gdk::Texture> = Figure::ALL
            .into_iter()
            .filter_map(
                |f| match gdk::Texture::from_bytes(&glib::Bytes::from_static(f.png())) {
                    Ok(t) => Some((f, t)),
                    Err(e) => {
                        eprintln!("archentic-shell: picture {}: {e}", f.file_name());
                        None
                    }
                },
            )
            .collect();
        // an image of fixed size: the 160 px texture is scaled down (sharp on HiDPI too)
        let figure = gtk4::Image::new();
        figure.add_css_class("archy-figure");
        figure.set_pixel_size(FIGURE_PX);
        figure.set_valign(gtk4::Align::Center);
        figure.set_can_target(false);
        let bar = gtk4::CenterBox::new();
        bar.set_start_widget(Some(&figure));
        bar.set_center_widget(Some(&content));
        window.set_child(Some(&bar));

        Self {
            window,
            content,
            figure,
            figures: Rc::new(figures),
            face_textures: Rc::default(),
            shown_figure: Rc::default(),
            status,
            question,
            answer,
            working,
            waiting,
            limit,
            confirm_box,
            confirm_question,
            confirm_detail,
            yes,
            no,
            details_head,
            details,
            input_rect: Cell::new(None),
        }
    }

    fn render(&self, view: &View) {
        fn set(l: &gtk4::Label, text: &str) {
            l.set_visible(!text.is_empty());
            if l.text() != text {
                l.set_text(text);
            }
        }
        set(&self.status, &view.status);
        if view.status_kind == StatusKind::Error {
            self.status.add_css_class("archy-error");
        } else {
            self.status.remove_css_class("archy-error");
        }
        set(&self.question, &view.question);
        set(&self.answer, &view.answer);
        set(&self.working, &view.working);
        self.waiting.set_visible(view.waiting);
        set(&self.limit, &view.limit);

        match &view.confirm {
            Some(c) => {
                set(&self.confirm_question, &c.question);
                set(&self.confirm_detail, &c.detail);
                let open = c.answered.is_none();
                self.yes.set_sensitive(open);
                self.no.set_sensitive(open);
                self.confirm_box.set_visible(true);
            }
            None => self.confirm_box.set_visible(false),
        }

        let head = if view.details_open {
            format!("{TEXT_DETAILS} ▾")
        } else if view.action_count > 0 {
            format!("{TEXT_DETAILS} ▸ ({})", view.action_count)
        } else {
            String::new()
        };
        set(&self.details_head, &head);
        set(&self.details, &view.details.join("\n"));

        let shown = (view.face.clone(), view.figure);
        if self.shown_figure.borrow().as_ref() != Some(&shown) {
            let texture = self.face_texture(&view.face, view.figure);
            self.figure.set_paintable(texture.as_ref());
            self.figure
                .update_property(&[gtk4::accessible::Property::Label(
                    &view.face.alt_text(view.figure),
                )]);
            *self.shown_figure.borrow_mut() = Some(shown);
        }

        if view.visible != self.window.is_visible() {
            if view.visible {
                self.window.present();
            } else {
                self.window.set_visible(false);
            }
        }
    }

    /// The picture of a persona in a state: Archy's own, the persona's file, or a circle with its
    /// initial (made once per persona).
    fn face_texture(&self, face: &Face, figure: Figure) -> Option<gdk::Texture> {
        let (letter, color, dir) = match face {
            Face::Archy => return self.figures.get(&figure).cloned(),
            Face::Pictures { dir, letter, color } => (*letter, color, Some(dir)),
            Face::Initial { letter, color } => (*letter, color, None),
        };
        let key = (face.clone(), figure);
        if let Some(t) = self.face_textures.borrow().get(&key) {
            return t.clone();
        }
        let from_file = dir.and_then(|dir| {
            figure
                .picture_candidates(dir)
                .iter()
                .find_map(|p| gdk::Texture::from_filename(p).ok())
        });
        let texture = from_file.or_else(|| circle_texture(letter, color));
        self.face_textures.borrow_mut().insert(key, texture.clone());
        texture
    }

    /// Pointer input only over the text column in the middle (where the buttons are); the rest
    /// of the strip lets clicks through to the windows below.
    /// Renders the strip as it would look at its natural height into a PNG (`--snapshot-dir`).
    fn snapshot_png(&self, path: &std::path::Path) -> Result<(), String> {
        let w = &self.window;
        let width = w.width().max(800);
        let (_, height, _, _) = w.measure(gtk4::Orientation::Vertical, width);
        // lay out now: on a locked or hidden screen the compositor sends no frames
        w.size_allocate(&gtk4::Allocation::new(0, 0, width, height), -1);
        let paintable = gtk4::WidgetPaintable::new(Some(w));
        let snap = gtk4::Snapshot::new();
        paintable.snapshot(&snap, width as f64, height as f64);
        let node = snap.to_node().ok_or_else(|| {
            format!(
                "nothing drawn (mapped {}, {width}×{height}, paintable {}×{})",
                w.is_mapped(),
                paintable.intrinsic_width(),
                paintable.intrinsic_height()
            )
        })?;
        let renderer = w.native().and_then(|n| n.renderer()).ok_or("no renderer")?;
        renderer
            .render_texture(&node, None)
            .save_to_png(path)
            .map_err(|e| e.to_string())
    }

    /// [`Strip::snapshot_png`] after a moment; GTK draws nothing until it painted a frame, so
    /// try again a few times.
    fn snapshot_later(&self, path: std::path::PathBuf, tries: u32) {
        let strip = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(200), move || {
            match strip.snapshot_png(&path) {
                Ok(()) => eprintln!("archentic-shell: snapshot {}", path.display()),
                Err(_) if tries > 1 => strip.snapshot_later(path, tries - 1),
                Err(e) => eprintln!("archentic-shell: snapshot failed: {e}"),
            }
        });
    }

    fn update_input_region(&self) {
        let Some(surface) = self.window.surface() else {
            return;
        };
        let rect = if self.window.is_visible() {
            self.content.compute_bounds(&self.window).map(|b| {
                (
                    b.x().floor() as i32,
                    b.y().floor() as i32,
                    b.width().ceil() as i32,
                    b.height().ceil() as i32,
                )
            })
        } else {
            None
        };
        if self.input_rect.get() == rect && rect.is_some() {
            return;
        }
        self.input_rect.set(rect);
        let region = gtk4::cairo::Region::create();
        if let Some((x, y, w, h)) = rect {
            let _ = region.union_rectangle(&gtk4::cairo::RectangleInt::new(x, y, w, h));
        }
        surface.set_input_region(Some(&region));
    }
}

/// `--test-click`: what to click by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TestClick {
    Yes,
    No,
    Details,
}

/// The strip, its state machine, the hide timer and the way out to the core.
struct Shell {
    strip: Strip,
    display: RefCell<Display>,
    /// Bumped whenever the deadline changes; a timer only acts if its generation is current.
    timer_gen: Cell<u64>,
    /// Events for the core (`confirm_answer`).
    out: async_channel::Sender<Event>,
    provider: gtk4::CssProvider,
    text_scale: Cell<f64>,
    test_click: Cell<Option<TestClick>>,
    /// `--snapshot-dir`: where pictures of the strip go, and how many were written.
    snapshot_dir: Option<std::path::PathBuf>,
    snapshots: Cell<u32>,
    /// The big surface in the middle (`None` with `--no-stage`).
    stage: Option<Rc<StageSurface>>,
}

impl Shell {
    fn apply(self: &Rc<Self>, input: &Input) {
        if let Input::Event(Event::ConfirmRequest {
            confirm_id,
            question,
            ..
        }) = input
        {
            eprintln!("archentic-shell: confirm_request {confirm_id}: {question}");
        }
        if let Some(stage) = &self.stage {
            match input {
                Input::Event(Event::Stage { cards, seq }) => stage.on_stage(cards, *seq),
                Input::Disconnected => stage.on_disconnected(),
                Input::Event(_) => {}
            }
        }
        let changed = self.display.borrow_mut().handle(input, now_ms());
        if changed {
            self.render();
        }
        self.arm_timer();
    }

    fn render(self: &Rc<Self>) {
        self.strip.render(self.display.borrow().view());
        // The size of the column may have changed: the input region follows the laid-out column
        // for the next frames (about 1 s). A single update after a fixed delay was not enough,
        // because the layer surface first has to be resized by the compositor: the "Ja"/"Nein"
        // row of a confirmation was not clickable.
        let this = self.clone();
        let frames = Cell::new(0u32);
        self.strip.window.add_tick_callback(move |_, _| {
            this.strip.update_input_region();
            frames.set(frames.get() + 1);
            if frames.get() < 60 {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        self.maybe_test_click();
        if let Some(dir) = &self.snapshot_dir
            && self.strip.window.is_visible()
        {
            let n = self.snapshots.get() + 1;
            self.snapshots.set(n);
            let path = dir.join(format!("strip-{n:02}.png"));
            self.strip.snapshot_later(path, 3);
        }
    }

    /// "Ja" or "Nein" was clicked.
    fn on_answer(self: &Rc<Self>, allow: bool) {
        let ev = self.display.borrow_mut().answer(allow);
        if let Some(ev) = ev {
            eprintln!(
                "archentic-shell: clicked {}",
                if allow { "Ja" } else { "Nein" }
            );
            if self.out.try_send(ev).is_err() {
                eprintln!("archentic-shell: cannot send the answer (no connection thread)");
            }
            self.render();
        }
    }

    /// The text of the strip was clicked.
    fn on_strip_click(self: &Rc<Self>) {
        if self.display.borrow_mut().toggle_details(now_ms()) {
            self.render();
            self.arm_timer();
        }
    }

    fn set_text_scale(&self, scale: f64) {
        if (scale - self.text_scale.get()).abs() < f64::EPSILON {
            return;
        }
        self.text_scale.set(scale);
        self.provider.load_from_string(&css(scale));
        eprintln!("archentic-shell: text_scale {scale}");
    }

    fn arm_timer(self: &Rc<Self>) {
        let generation = self.timer_gen.get() + 1;
        self.timer_gen.set(generation);
        let Some(deadline) = self.display.borrow().deadline() else {
            return;
        };
        let wait = deadline.saturating_sub(now_ms());
        let this = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(wait), move || {
            if this.timer_gen.get() != generation {
                return;
            }
            if this.display.borrow_mut().tick(now_ms()) {
                this.render();
            }
            // Not yet due (clock moved) or a new deadline: try again.
            if this.display.borrow().deadline().is_some() {
                this.arm_timer();
            }
        });
    }

    /// `--test-click`: once there is something to click, click it like a person would (after a
    /// moment, through the same GTK handlers).
    fn maybe_test_click(self: &Rc<Self>) {
        let Some(what) = self.test_click.get() else {
            return;
        };
        let ready = {
            let d = self.display.borrow();
            let v = d.view();
            match what {
                TestClick::Yes | TestClick::No => {
                    v.confirm.as_ref().is_some_and(|c| c.answered.is_none())
                }
                TestClick::Details => v.visible && v.action_count > 0 && !v.details_open,
            }
        };
        if !ready {
            return;
        }
        self.test_click.set(None);
        let this = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(1500), move || {
            eprintln!("archentic-shell: test click {what:?}");
            match what {
                TestClick::Yes => this.strip.yes.emit_clicked(),
                TestClick::No => this.strip.no.emit_clicked(),
                TestClick::Details => this.on_strip_click(),
            }
        });
    }
}

fn main() -> glib::ExitCode {
    ensure_layer_shell_linked();
    let seconds = parse_seconds();
    let endpoint = net::choose_endpoint(arg_value("core"), std::env::var("ARCHENTIC_CORE").ok());
    let cfg_path = config_path(
        arg_value("config"),
        std::env::var("ARCHENTIC_SHELL_CONFIG").ok(),
    );
    let test_click = match arg_value("test-click").as_deref() {
        None => None,
        Some("yes") => Some(TestClick::Yes),
        Some("no") => Some(TestClick::No),
        Some("details") => Some(TestClick::Details),
        Some(other) => {
            eprintln!("archentic-shell: --test-click takes yes, no or details, not {other:?}");
            return glib::ExitCode::from(2);
        }
    };
    let no_stage = std::env::args().any(|a| a == "--no-stage");
    let browser_fallback = !std::env::args().any(|a| a == "--no-browser-fallback");
    let stage_url = (!no_stage).then(|| {
        stage::stage_url(
            &endpoint,
            arg_value("stage-url").or_else(|| std::env::var("ARCHENTIC_STAGE_URL").ok()),
        )
    });
    eprintln!(
        "archentic-shell: core at {endpoint}, settings {}, stage {}",
        cfg_path.display(),
        stage_url.as_deref().unwrap_or("off")
    );

    let app = gtk4::Application::builder()
        .application_id("dev.archentic.Shell")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();

    // Keeps the application alive while the strip is hidden.
    let hold: Rc<RefCell<Option<gtk4::gio::ApplicationHoldGuard>>> = Rc::default();
    let hold2 = hold.clone();
    let endpoint = RefCell::new(Some(endpoint));

    app.connect_activate(move |app| {
        let Some(endpoint) = endpoint.borrow_mut().take() else {
            return;
        };
        if !gtk4_layer_shell::is_supported() {
            eprintln!("archentic-shell: layer-shell is not supported by this compositor");
            std::process::exit(3);
        }
        let cfg = ShellConfig::load(&cfg_path).unwrap_or_else(|e| {
            eprintln!("archentic-shell: {e}; using the defaults");
            ShellConfig::default()
        });
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(&css(cfg.text_scale));
        gtk4::style_context_add_provider_for_display(
            &gdk::Display::default().expect("no display"),
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        if cfg.text_scale != 1.0 {
            eprintln!("archentic-shell: text_scale {}", cfg.text_scale);
        }

        *hold2.borrow_mut() = Some(app.hold());
        let (out_tx, out_rx) = async_channel::unbounded();
        let shell = Rc::new(Shell {
            strip: Strip::new(app),
            display: RefCell::new(Display::new()),
            timer_gen: Cell::new(0),
            out: out_tx,
            provider,
            text_scale: Cell::new(cfg.text_scale),
            test_click: Cell::new(test_click),
            snapshot_dir: arg_value("snapshot-dir").map(std::path::PathBuf::from),
            snapshots: Cell::new(0),
            stage: stage_url.clone().map(|url| {
                StageSurface::new(
                    app,
                    url,
                    browser_fallback,
                    arg_value("snapshot-dir").map(std::path::PathBuf::from),
                )
            }),
        });

        // pointer: the buttons and a click on the text
        let s = shell.clone();
        shell.strip.yes.connect_clicked(move |_| s.on_answer(true));
        let s = shell.clone();
        shell.strip.no.connect_clicked(move |_| s.on_answer(false));
        let click = gtk4::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        let s = shell.clone();
        click.connect_released(move |_, _, _, _| s.on_strip_click());
        if let Some(text_box) = shell.strip.content.first_child() {
            text_box.add_controller(click);
        }
        // a new size of the surface: new input region
        let s = shell.clone();
        shell.strip.window.connect_map(move |_| {
            let s2 = s.clone();
            glib::timeout_add_local_once(Duration::from_millis(40), move || {
                s2.strip.update_input_region();
            });
        });

        // shell.toml: a new text_scale applies at once
        let mut watcher = ConfigWatcher::new(cfg_path.clone());
        let s = shell.clone();
        glib::timeout_add_local(CONFIG_POLL, move || {
            match watcher.poll() {
                None => {}
                Some(Ok(c)) => {
                    s.set_text_scale(c.text_scale);
                    s.render();
                }
                Some(Err(e)) => eprintln!(
                    "archentic-shell: {} ({e}); keeping the text size",
                    watcher.path().display()
                ),
            }
            glib::ControlFlow::Continue
        });

        let (tx, rx) = async_channel::unbounded();
        net::spawn(endpoint, tx, out_rx);
        glib::spawn_future_local(async move {
            while let Ok(input) = rx.recv().await {
                shell.apply(&input);
            }
        });

        if let Some(s) = seconds {
            quit_after(app, s);
        }
    });

    let code = app.run_with_args::<&str>(&[]);
    drop(hold.borrow_mut().take());
    code
}
