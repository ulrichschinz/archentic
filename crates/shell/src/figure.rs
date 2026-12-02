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

#[cfg(test)]
mod tests {
    use super::*;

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
