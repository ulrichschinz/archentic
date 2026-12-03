//! Agent Archy's figure at the left of the strip: one small picture per state (contract step 6,
//! "shell v1"). The pictures are 160×160 PNGs in `web/assets/archy/` (made from
//! `docs/archy/serie/` by `scripts/make-archy-assets.sh`), embedded into the binary.

/// The state Agent Archy's picture shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Figure {
    /// Hears the person (`03-ich-hoere`).
    #[default]
    Listening,
    /// Thinks or works on the answer (`04-denkt-nach`).
    Thinking,
    /// The answer is done (`05-fertig`).
    Done,
    /// Something went wrong (`06-geht-nicht`).
    Cannot,
    /// Asks before an action, the guardian (`07-waechterin`).
    Guardian,
}

impl Figure {
    pub const ALL: [Figure; 5] = [
        Figure::Listening,
        Figure::Thinking,
        Figure::Done,
        Figure::Cannot,
        Figure::Guardian,
    ];

    /// File name in `web/assets/archy/`.
    pub fn file_name(self) -> &'static str {
        match self {
            Figure::Listening => "archy-03-listening.png",
            Figure::Thinking => "archy-04-thinking.png",
            Figure::Done => "archy-05-done.png",
            Figure::Cannot => "archy-06-cannot.png",
            Figure::Guardian => "archy-07-guardian.png",
        }
    }

    /// The embedded PNG.
    pub fn png(self) -> &'static [u8] {
        match self {
            Figure::Listening => {
                include_bytes!("../../../web/assets/archy/archy-03-listening.png")
            }
            Figure::Thinking => include_bytes!("../../../web/assets/archy/archy-04-thinking.png"),
            Figure::Done => include_bytes!("../../../web/assets/archy/archy-05-done.png"),
            Figure::Cannot => include_bytes!("../../../web/assets/archy/archy-06-cannot.png"),
            Figure::Guardian => include_bytes!("../../../web/assets/archy/archy-07-guardian.png"),
        }
    }

    /// Short German description, used as the accessible label of the picture.
    pub fn alt_text(self) -> &'static str {
        match self {
            Figure::Listening => "Agent Archy hört zu",
            Figure::Thinking => "Agent Archy denkt nach",
            Figure::Done => "Agent Archy ist fertig",
            Figure::Cannot => "Agent Archy: das geht gerade nicht",
            Figure::Guardian => "Agent Archy fragt nach",
        }
    }
}

/// Who is shown at the left of the strip (step 7: one face per persona).
#[derive(Debug, Clone, PartialEq, Eq, Default, Hash)]
pub enum Face {
    /// Agent Archy's own pictures (persona `archy`, or `archy…` without a figure folder).
    #[default]
    Archy,
    /// A folder with one picture per state (the persona's `figure`); a missing picture falls back
    /// to the circle.
    Pictures {
        dir: std::path::PathBuf,
        letter: char,
        color: String,
    },
    /// A plain circle with the persona's initial in its colour.
    Initial { letter: char, color: String },
}

/// Colour of a circle when the persona names none.
pub const DEFAULT_CIRCLE_COLOR: &str = "#7c5cff";

impl Face {
    /// The face of the active persona from `status` (none: Agent Archy).
    pub fn of(persona: Option<&protocol::ActivePersona>) -> Face {
        let Some(p) = persona else {
            return Face::Archy;
        };
        let letter = p
            .name
            .chars()
            .find(|c| c.is_alphanumeric())
            .or_else(|| p.id.chars().next())
            .map(|c| c.to_uppercase().next().unwrap_or(c))
            .unwrap_or('?');
        let color = p
            .color
            .as_deref()
            .map(str::trim)
            .filter(|c| parse_color(c).is_some())
            .unwrap_or(DEFAULT_CIRCLE_COLOR)
            .to_string();
        match p.figure.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
            Some(dir) => Face::Pictures {
                dir: expand_home(dir),
                letter,
                color,
            },
            None if p.id.starts_with("archy") => Face::Archy,
            None => Face::Initial { letter, color },
        }
    }

    /// Short German description for the accessible label.
    pub fn alt_text(&self, figure: Figure) -> String {
        match self {
            Face::Archy => figure.alt_text().to_string(),
            Face::Pictures { letter, .. } | Face::Initial { letter, .. } => {
                format!("Persona {letter}: {}", figure.state_words())
            }
        }
    }
}

impl Figure {
    /// The state in a few German words.
    pub fn state_words(self) -> &'static str {
        match self {
            Figure::Listening => "hört zu",
            Figure::Thinking => "denkt nach",
            Figure::Done => "ist fertig",
            Figure::Cannot => "das geht gerade nicht",
            Figure::Guardian => "fragt nach",
        }
    }

    /// Where a persona's picture of this state may be in its figure folder: the name of Archy's
    /// picture (`archy-05-done.png`) or without the prefix (`05-done.png`).
    pub fn picture_candidates(self, dir: &std::path::Path) -> [std::path::PathBuf; 2] {
        let name = self.file_name();
        [
            dir.join(name),
            dir.join(name.strip_prefix("archy-").unwrap_or(name)),
        ]
    }
}

fn expand_home(p: &str) -> std::path::PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_default()
            .join(rest),
        None => std::path::PathBuf::from(p),
    }
}

/// `#rrggbb` → red, green, blue in 0..1.
pub fn parse_color(c: &str) -> Option<(f64, f64, f64)> {
    let hex = c.strip_prefix('#')?;
    if hex.len() != 6 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    let ch = |i: usize| {
        u8::from_str_radix(&hex[i..i + 2], 16)
            .ok()
            .map(|v| v as f64 / 255.0)
    };
    Some((ch(0)?, ch(2)?, ch(4)?))
}

/// A circle with a letter, `size`×`size` pixels, as cairo ARGB32 (premultiplied, native byte
/// order: BGRA on little-endian machines). Returns the pixels and the stride.
pub fn circle_pixels(letter: char, color: &str, size: i32) -> Result<(Vec<u8>, usize), String> {
    use gtk4::cairo;
    let (r, g, b) = parse_color(color).unwrap_or((0.486, 0.361, 1.0));
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, size, size)
        .map_err(|e| format!("cairo surface: {e}"))?;
    {
        let cr = cairo::Context::new(&surface).map_err(|e| format!("cairo context: {e}"))?;
        let s = size as f64;
        cr.arc(s / 2.0, s / 2.0, s * 0.46, 0.0, std::f64::consts::TAU);
        cr.set_source_rgb(r, g, b);
        cr.fill_preserve().map_err(|e| format!("cairo fill: {e}"))?;
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.85);
        cr.set_line_width(s * 0.035);
        cr.stroke().map_err(|e| format!("cairo stroke: {e}"))?;
        // white letter, or dark on a light colour
        let light = 0.299 * r + 0.587 * g + 0.114 * b > 0.7;
        if light {
            cr.set_source_rgb(0.12, 0.12, 0.14);
        } else {
            cr.set_source_rgb(1.0, 1.0, 1.0);
        }
        cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
        cr.set_font_size(s * 0.52);
        let text = letter.to_string();
        let ext = cr
            .text_extents(&text)
            .map_err(|e| format!("cairo text: {e}"))?;
        cr.move_to(
            s / 2.0 - ext.width() / 2.0 - ext.x_bearing(),
            s / 2.0 - ext.height() / 2.0 - ext.y_bearing(),
        );
        cr.show_text(&text)
            .map_err(|e| format!("cairo text: {e}"))?;
    }
    surface.flush();
    let stride = surface.stride() as usize;
    let data = surface
        .data()
        .map_err(|e| format!("cairo data: {e}"))?
        .to_vec();
    Ok((data, stride))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn persona(
        id: &str,
        name: &str,
        color: Option<&str>,
        figure: Option<&str>,
    ) -> protocol::ActivePersona {
        protocol::ActivePersona {
            id: id.into(),
            name: name.into(),
            color: color.map(Into::into),
            figure: figure.map(Into::into),
        }
    }

    #[test]
    fn face_per_persona() {
        assert_eq!(Face::of(None), Face::Archy);
        assert_eq!(
            Face::of(Some(&persona(
                "archy",
                "Agent Archy",
                Some("#7c5cff"),
                None
            ))),
            Face::Archy
        );
        assert_eq!(
            Face::of(Some(&persona("archy-formal", "Archy", None, Some("")))),
            Face::Archy
        );
        assert_eq!(
            Face::of(Some(&persona("greta", "Greta", Some("#4a6fa5"), None))),
            Face::Initial {
                letter: 'G',
                color: "#4a6fa5".into()
            }
        );
        // a broken colour: the default; a lower-case name: upper-case initial
        assert_eq!(
            Face::of(Some(&persona("emma", "ännchen", Some("blue"), None))),
            Face::Initial {
                letter: 'Ä',
                color: DEFAULT_CIRCLE_COLOR.into()
            }
        );
        match Face::of(Some(&persona("ada", "Ada", None, Some("/x/ada")))) {
            Face::Pictures { dir, letter, .. } => {
                assert_eq!(dir, std::path::PathBuf::from("/x/ada"));
                assert_eq!(letter, 'A');
            }
            other => panic!("unexpected {other:?}"),
        }
        let c = Figure::Done.picture_candidates(std::path::Path::new("/f"));
        assert_eq!(c[0], std::path::PathBuf::from("/f/archy-05-done.png"));
        assert_eq!(c[1], std::path::PathBuf::from("/f/05-done.png"));
    }

    #[test]
    fn circle_has_the_colour() {
        let (px, stride) = circle_pixels('G', "#4a6fa5", 160).unwrap();
        assert_eq!(px.len(), stride * 160);
        // corner transparent, a point inside the circle but off the letter in the colour
        let at = |x: usize, y: usize| &px[y * stride + x * 4..y * stride + x * 4 + 4];
        assert_eq!(at(2, 2)[3], 0);
        let p = at(80, 30);
        // little-endian BGRA
        assert_eq!((p[2], p[1], p[0], p[3]), (0x4a, 0x6f, 0xa5, 255));
        // the letter is there: some white pixels in the middle
        let white = (60..100)
            .flat_map(|y| (60..100).map(move |x| (x, y)))
            .filter(|&(x, y)| at(x, y)[0] > 240 && at(x, y)[1] > 240)
            .count();
        assert!(white > 50, "{white}");
    }

    #[test]
    fn pictures_are_small_pngs_of_160px() {
        for f in Figure::ALL {
            let png = f.png();
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "{f:?}");
            // IHDR: width and height big-endian at bytes 16..24
            let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
            let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
            assert_eq!((w, h), (160, 160), "{f:?}");
            assert!(png.len() < 120_000, "{f:?} is {} bytes", png.len());
            assert!(f.file_name().ends_with(".png"));
        }
    }
}
