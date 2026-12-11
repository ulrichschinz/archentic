//! The big surface in the middle of the screen (contract step 6, "shell v1: die große Fläche"):
//! when to show it, where it takes clicks, and which page it loads. Pure logic, unit-tested; the
//! GTK side is in `main.rs`.
//!
//! - The surface appears as soon as the stage has cards and disappears when it is empty
//!   (`stage {cards, seq}` from the core, always the whole state). A `stage` with a lower `seq`
//!   than the last one is stale and ignored; after a lost connection the stage counts as empty
//!   (the core forgets it on restart) and any `seq` is taken again.
//! - Pointer input only over the cards: the page reports their rectangles in CSS px through the
//!   script message handler `archy`:
//!   `{"type":"cards_rect","x":…,"y":…,"width":…,"height":…}` or
//!   `{"type":"cards_rect","rects":[{"x":…,"y":…,"width":…,"height":…}, …]}`.
//!   Until the first report the whole surface takes clicks. The page reports after every change
//!   of its cards and on `resize` (the shell fires a `resize` each time the surface appears, so
//!   a report made while it was hidden is renewed).
//! - The page: `<core base URL>/stage/`, derived from the core endpoint.
//!
//! The `stage` event itself is `protocol::Event::Stage { cards, seq }`; only the number of cards
//! and `seq` matter here.

use serde::Deserialize;

use crate::net::Endpoint;

/// Share of the output's width and height the surface covers.
pub const SURFACE_FRACTION: f64 = 0.8;
/// After showing: if the surface is not mapped by then, open the page in the browser instead.
pub const FALLBACK_AFTER_MS: u64 = 3_000;

// ---------------------------------------------------------------- page URL and geometry

/// The stage page of the core: `--stage-url`/`ARCHENTIC_STAGE_URL` if set, else the core's base
/// URL + `/stage/` (`ws://h:p/…` → `http://h:p/stage/`, `wss://` → `https://`). A Unix socket
/// says nothing about HTTP, so then the default address `127.0.0.1:8890` is used.
pub fn stage_url(endpoint: &Endpoint, overridden: Option<String>) -> String {
    if let Some(u) = overridden
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
    {
        return u;
    }
    let default = format!("http://{}/stage/", protocol::DEFAULT_CORE_ADDR);
    let Endpoint::Ws(url) = endpoint else {
        return default;
    };
    let (scheme, rest) = if let Some(r) = url.strip_prefix("ws://") {
        ("http", r)
    } else if let Some(r) = url.strip_prefix("wss://") {
        ("https", r)
    } else {
        return default;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() {
        return default;
    }
    format!("{scheme}://{host}/stage/")
}

/// Margins (left/right, top/bottom) in px that leave a surface of [`SURFACE_FRACTION`] of an
/// output of `width`×`height` in its middle (the surface is anchored to all four edges).
pub fn margins(width: i32, height: i32) -> (i32, i32) {
    let side = |len: i32| ((len.max(0) as f64 * (1.0 - SURFACE_FRACTION)) / 2.0).round() as i32;
    (side(width), side(height))
}

/// Step 8: does the stage want the keyboard? Only while a card of the Mappe is shown (its keys
/// ← Nein, ↑ Anders, → Ja); the surface then takes keys on demand (after a click into it), never
/// exclusively, so typing elsewhere goes on.
pub fn wants_keyboard(cards: &[protocol::Card]) -> bool {
    cards.iter().any(|c| c.kind == protocol::CardKind::Proposal)
}

/// A rectangle in surface coordinates (px).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// A rectangle as the page reports it, in CSS px (fractions allowed).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct CssRect {
    pub x: f64,
    pub y: f64,
    #[serde(alias = "w")]
    pub width: f64,
    #[serde(alias = "h")]
    pub height: f64,
}

impl CssRect {
    /// Whole pixels covering the rectangle at `zoom` (CSS px → surface px), cut to the surface;
    /// `None` when nothing is left.
    pub fn to_surface(self, zoom: f64, surface_w: i32, surface_h: i32) -> Option<Rect> {
        let vals = [self.x, self.y, self.width, self.height, zoom];
        if vals.iter().any(|v| !v.is_finite()) || self.width <= 0.0 || self.height <= 0.0 {
            return None;
        }
        let x0 = ((self.x * zoom).floor() as i32).clamp(0, surface_w);
        let y0 = ((self.y * zoom).floor() as i32).clamp(0, surface_h);
        let x1 = (((self.x + self.width) * zoom).ceil() as i32).clamp(0, surface_w);
        let y1 = (((self.y + self.height) * zoom).ceil() as i32).clamp(0, surface_h);
        (x1 > x0 && y1 > y0).then(|| Rect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        })
    }
}

/// What the page says through the `archy` message handler.
#[derive(Debug, Clone, PartialEq)]
pub enum PageMessage {
    /// Where the cards are now (CSS px). Empty: no cards, clicks go through everywhere.
    CardsRect(Vec<CssRect>),
    /// Anything else (logged, otherwise ignored).
    Other(String),
}

/// Parses a message of the page. The page may post an object or a JSON string.
pub fn parse_page_message(json: &str) -> PageMessage {
    let other = || PageMessage::Other(json.chars().take(160).collect());
    let mut value: serde_json::Value = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(_) => return other(),
    };
    if let Some(inner) = value.as_str() {
        match serde_json::from_str(inner) {
            Ok(v) => value = v,
            Err(_) => return other(),
        }
    }
    if value.get("type").and_then(|t| t.as_str()) != Some("cards_rect") {
        return other();
    }
    // the stage page (web/stage/host.js) says `{"type":"cards_rect","empty":true}` when it
    // shows nothing: all clicks go through
    if value.get("empty").and_then(|e| e.as_bool()) == Some(true) {
        return PageMessage::CardsRect(Vec::new());
    }
    if let Some(list) = value.get("rects") {
        return match serde_json::from_value::<Vec<CssRect>>(list.clone()) {
            Ok(rects) => PageMessage::CardsRect(rects),
            Err(_) => other(),
        };
    }
    match serde_json::from_value::<CssRect>(value) {
        Ok(r) => PageMessage::CardsRect(vec![r]),
        Err(_) => other(),
    }
}

// ---------------------------------------------------------------- state machine

/// When the big surface is shown and where it takes clicks.
#[derive(Debug, Clone, Default)]
pub struct StageDisplay {
    /// `seq` of the last `stage` taken; `None` before the first one and after a lost connection.
    seq: Option<u64>,
    cards: usize,
    /// Last report of the page; `None` until the first.
    rects: Option<Vec<CssRect>>,
    /// The browser fallback was used since the surface was last shown.
    fallback_used: bool,
}

impl StageDisplay {
    pub fn new() -> Self {
        Self::default()
    }

    /// The surface should be on screen.
    pub fn visible(&self) -> bool {
        self.cards > 0
    }

    /// Number of cards on the stage.
    pub fn cards(&self) -> usize {
        self.cards
    }

    /// A `stage` event. Returns true when the visibility changed.
    pub fn on_stage(&mut self, cards: usize, seq: u64) -> bool {
        if let Some(last) = self.seq
            && seq < last
        {
            return false;
        }
        self.seq = Some(seq);
        self.set_cards(cards)
    }

    /// The connection to the core is gone: nothing to show (the page has lost it too). Returns
    /// true when the visibility changed.
    pub fn on_disconnected(&mut self) -> bool {
        self.seq = None;
        self.set_cards(0)
    }

    /// The page reported where its cards are.
    pub fn on_cards_rect(&mut self, rects: Vec<CssRect>) {
        self.rects = Some(rects);
    }

    /// The input region of a surface of `width`×`height` px at page zoom `zoom`: the reported
    /// cards, or the whole surface before the first report.
    pub fn input_region(&self, zoom: f64, width: i32, height: i32) -> Vec<Rect> {
        match &self.rects {
            None => vec![Rect {
                x: 0,
                y: 0,
                width: width.max(0),
                height: height.max(0),
            }],
            Some(rects) => rects
                .iter()
                .filter_map(|r| r.to_surface(zoom, width, height))
                .collect(),
        }
    }

    /// Asked [`FALLBACK_AFTER_MS`] after showing: true (once per showing) when the surface
    /// should be on screen but the compositor has not mapped it, so the page should be opened
    /// in the browser instead.
    pub fn browser_fallback_due(&mut self, mapped: bool) -> bool {
        if !self.visible() || mapped || self.fallback_used {
            return false;
        }
        self.fallback_used = true;
        true
    }

    fn set_cards(&mut self, n: usize) -> bool {
        let was = self.visible();
        self.cards = n;
        if was && !self.visible() {
            self.fallback_used = false;
        }
        was != self.visible()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_stage_event_of_the_contract() {
        let text = r#"{"v":0,"ts_ms":1,"type":"stage","seq":7,"cards":[
            {"card_id":"a1","kind":"choice","title":"Züge nach München",
             "items":[{"label":"ICE 512","detail":"6:13"},{"label":"RE 4010"}],"chosen":1},
            {"card_id":"a2","kind":"gallery","items":[{"path":"/x.jpg","url":"/stage/file/t1"}],
             "page":2,"version":3,"turn_id":"t9"}]}"#;
        let env = protocol::Envelope::from_json(text).unwrap();
        let protocol::Event::Stage { cards, seq } = env.event else {
            panic!("not a stage event");
        };
        assert_eq!(seq, 7);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].kind, protocol::CardKind::Choice);
        assert_eq!(cards[0].chosen, Some(1));
        assert_eq!(cards[1].page, 2);
        assert_eq!(cards[1].items[0].url.as_deref(), Some("/stage/file/t1"));
    }

    #[test]
    fn url_follows_the_core_endpoint() {
        let ws = |u: &str| Endpoint::Ws(u.into());
        assert_eq!(
            stage_url(&ws("ws://127.0.0.1:8890/events"), None),
            "http://127.0.0.1:8890/stage/"
        );
        assert_eq!(
            stage_url(&ws("ws://127.0.0.1:8991/events"), None),
            "http://127.0.0.1:8991/stage/"
        );
        assert_eq!(
            stage_url(&ws("wss://example.org/events?x=1"), None),
            "https://example.org/stage/"
        );
        assert_eq!(
            stage_url(&Endpoint::Unix("/run/c.sock".into()), None),
            "http://127.0.0.1:8890/stage/"
        );
        assert_eq!(
            stage_url(
                &ws("ws://127.0.0.1:8890/events"),
                Some("http://127.0.0.1:9000/s/".into())
            ),
            "http://127.0.0.1:9000/s/"
        );
        assert_eq!(
            stage_url(&ws("ws://127.0.0.1:8890/events"), Some(" ".into())),
            "http://127.0.0.1:8890/stage/"
        );
    }

    #[test]
    fn margins_leave_eighty_percent() {
        assert_eq!(margins(1920, 1080), (192, 108));
        assert_eq!(margins(2560, 1440), (256, 144));
        assert_eq!(margins(0, -5), (0, 0));
    }

    #[test]
    fn shown_while_there_are_cards() {
        let mut s = StageDisplay::new();
        assert!(!s.visible());
        assert!(!s.on_stage(0, 0), "empty stays hidden");
        assert!(s.on_stage(1, 1));
        assert!(s.visible());
        assert!(!s.on_stage(3, 2), "more cards: still shown");
        assert_eq!(s.cards(), 3);
        assert!(!s.on_stage(3, 2), "the same again changes nothing");
        assert!(s.on_stage(0, 3));
        assert!(!s.visible());
    }

    #[test]
    fn stale_stage_is_ignored() {
        let mut s = StageDisplay::new();
        s.on_stage(2, 5);
        assert!(!s.on_stage(0, 4), "older than the last");
        assert!(s.visible());
        assert!(s.on_stage(0, 6));
    }

    #[test]
    fn lost_connection_hides_and_forgets_seq() {
        let mut s = StageDisplay::new();
        s.on_stage(1, 40);
        assert!(s.on_disconnected());
        assert!(!s.visible());
        assert!(!s.on_disconnected());
        // the restarted core counts from the start again
        assert!(s.on_stage(1, 1));
        assert!(s.visible());
    }

    #[test]
    fn input_region_is_whole_surface_until_the_page_reports() {
        let mut s = StageDisplay::new();
        assert_eq!(
            s.input_region(1.0, 1536, 864),
            vec![Rect {
                x: 0,
                y: 0,
                width: 1536,
                height: 864
            }]
        );
        s.on_cards_rect(vec![CssRect {
            x: 100.4,
            y: 50.0,
            width: 600.2,
            height: 400.0,
        }]);
        assert_eq!(
            s.input_region(1.0, 1536, 864),
            vec![Rect {
                x: 100,
                y: 50,
                width: 601,
                height: 400
            }]
        );
        // zoomed page, and a rect partly outside the surface is cut
        s.on_cards_rect(vec![
            CssRect {
                x: 10.0,
                y: 10.0,
                width: 20.0,
                height: 20.0,
            },
            CssRect {
                x: 1500.0,
                y: 800.0,
                width: 400.0,
                height: 400.0,
            },
            CssRect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 10.0,
            },
        ]);
        assert_eq!(
            s.input_region(1.5, 1536, 864),
            vec![Rect {
                x: 15,
                y: 15,
                width: 30,
                height: 30
            }]
        );
        assert_eq!(
            s.input_region(1.0, 1536, 864),
            vec![
                Rect {
                    x: 10,
                    y: 10,
                    width: 20,
                    height: 20
                },
                Rect {
                    x: 1500,
                    y: 800,
                    width: 36,
                    height: 64
                }
            ]
        );
        // no cards reported: nothing takes clicks
        s.on_cards_rect(vec![]);
        assert!(s.input_region(1.0, 1536, 864).is_empty());
    }

    #[test]
    fn page_messages() {
        let one = CssRect {
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0,
        };
        assert_eq!(
            parse_page_message(r#"{"type":"cards_rect","x":1,"y":2,"width":3,"height":4}"#),
            PageMessage::CardsRect(vec![one])
        );
        assert_eq!(
            parse_page_message(r#"{"type":"cards_rect","x":1,"y":2,"w":3,"h":4}"#),
            PageMessage::CardsRect(vec![one])
        );
        assert_eq!(
            parse_page_message(
                r#"{"type":"cards_rect","rects":[{"x":1,"y":2,"width":3,"height":4}]}"#
            ),
            PageMessage::CardsRect(vec![one])
        );
        assert_eq!(
            parse_page_message(r#""{\"type\":\"cards_rect\",\"rects\":[]}""#),
            PageMessage::CardsRect(vec![])
        );
        assert_eq!(
            parse_page_message(r#"{"type":"cards_rect","empty":true}"#),
            PageMessage::CardsRect(vec![])
        );
        assert!(matches!(
            parse_page_message(r#"{"type":"hello"}"#),
            PageMessage::Other(_)
        ));
        assert!(matches!(
            parse_page_message(r#"{"type":"cards_rect","x":"a"}"#),
            PageMessage::Other(_)
        ));
        assert!(matches!(
            parse_page_message("\"first-frame\""),
            PageMessage::Other(_)
        ));
    }

    #[test]
    fn browser_fallback_once_per_showing() {
        let mut s = StageDisplay::new();
        assert!(!s.browser_fallback_due(false), "nothing to show");
        s.on_stage(1, 1);
        assert!(!s.browser_fallback_due(true), "on screen");
        assert!(s.browser_fallback_due(false));
        assert!(!s.browser_fallback_due(false), "only once");
        s.on_stage(2, 2);
        assert!(!s.browser_fallback_due(false), "still the same showing");
        s.on_stage(0, 3);
        s.on_stage(1, 4);
        assert!(s.browser_fallback_due(false), "a new showing");
    }

    #[test]
    fn keyboard_only_for_the_mappe() {
        let card = |kind| protocol::Card {
            card_id: "c1".into(),
            kind,
            title: None,
            text: Some("x".into()),
            items: Vec::new(),
            page: 0,
            chosen: None,
            version: 0,
            turn_id: None,
            proposal: None,
        };
        assert!(!wants_keyboard(&[]));
        assert!(!wants_keyboard(&[card(protocol::CardKind::Text)]));
        assert!(wants_keyboard(&[card(protocol::CardKind::Proposal)]));
    }
}
