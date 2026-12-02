//! Tolerant matching of what a person says (often through speech recognition) to theme names
//! and windows: case, umlauts, spaces and small spelling slips do not matter.

use crate::hypr::Client;

/// Lower case, umlauts to their base vowel (`ä` → `a`), `ß` → `ss`, only letters and digits.
pub fn fold(s: &str) -> String {
    fold_with(s, false)
}

/// Like [`fold`], but umlauts written out (`ä` → `ae`).
pub fn fold_e(s: &str) -> String {
    fold_with(s, true)
}

fn fold_with(s: &str, umlaut_e: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'ä' | 'á' | 'à' | 'â' => {
                out.push('a');
                if umlaut_e && c == 'ä' {
                    out.push('e');
                }
            }
            'ö' | 'ó' | 'ò' | 'ô' => {
                out.push('o');
                if umlaut_e && c == 'ö' {
                    out.push('e');
                }
            }
            'ü' | 'ú' | 'ù' | 'û' => {
                out.push('u');
                if umlaut_e && c == 'ü' {
                    out.push('e');
                }
            }
            'é' | 'è' | 'ê' => out.push('e'),
            'ß' => out.push_str("ss"),
            c if c.is_ascii_alphanumeric() => out.push(c),
            _ => {}
        }
    }
    out
}

/// Edit distance (Levenshtein) on characters.
pub fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            cur[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Finds the theme the person meant. Exact (folded) match first, then a unique prefix, then the
/// closest name within a small edit distance.
pub fn match_theme(input: &str, names: &[String]) -> Result<String, String> {
    let wanted = [fold(input), fold_e(input)];
    if wanted[0].is_empty() {
        return Err("Kein Theme-Name angegeben.".into());
    }
    let folded: Vec<(String, &String)> = names.iter().map(|n| (fold(n), n)).collect();
    if let Some((_, n)) = folded.iter().find(|(f, _)| wanted.contains(f)) {
        return Ok((*n).clone());
    }
    let prefixed: Vec<&String> = folded
        .iter()
        .filter(|(f, _)| wanted.iter().any(|w| f.starts_with(w.as_str())))
        .map(|(_, n)| *n)
        .collect();
    match prefixed.len() {
        0 => {}
        1 => return Ok(prefixed[0].clone()),
        _ => {
            let list: Vec<&str> = prefixed.iter().map(|s| s.as_str()).collect();
            return Err(format!(
                "„{input}“ passt zu mehreren Themes: {}.",
                list.join(", ")
            ));
        }
    }
    let mut best: Vec<(usize, &String)> = folded
        .iter()
        .map(|(f, n)| {
            (
                wanted
                    .iter()
                    .map(|w| distance(w, f))
                    .min()
                    .unwrap_or(usize::MAX),
                *n,
            )
        })
        .collect();
    best.sort();
    let limit = (wanted[0].chars().count() / 4).clamp(1, 3);
    match best.as_slice() {
        [(d, n), rest @ ..] if *d <= limit && rest.first().is_none_or(|(d2, _)| d2 > d) => {
            Ok((*n).clone())
        }
        _ => Err(format!(
            "Kein Theme passt eindeutig zu „{input}“. Vorhanden: {}.",
            names.join(", ")
        )),
    }
}

/// Words that stand for a kind of program rather than a name.
const ALIASES: &[(&[&str], &[&str])] = &[
    (
        &["terminal", "konsole", "kommandozeile", "shell"],
        &[
            "ghostty",
            "kitty",
            "alacritty",
            "foot",
            "terminal",
            "wezterm",
            "konsole",
        ],
    ),
    (
        &["browser", "webbrowser", "internet"],
        &["brave", "chrome", "chromium", "firefox", "librewolf", "zen"],
    ),
    (&["obs", "aufnahme", "streaming"], &["obs"]),
];

/// The window the person meant: an address (`0x…`), a program (class, also short words like
/// "Brave", "Terminal") or part of the title. Several matches: the most recently used one.
/// Returns the window and how many matched equally well.
pub fn resolve_window<'a>(
    clients: &'a [Client],
    query: &str,
) -> Result<(&'a Client, usize), String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Kein Fenster angegeben.".into());
    }
    if q.starts_with("0x") {
        return clients
            .iter()
            .find(|c| c.address.eq_ignore_ascii_case(q))
            .map(|c| (c, 1))
            .ok_or_else(|| format!("Kein Fenster mit der Adresse {q}."));
    }
    let fq = fold(q);
    let fq_e = fold_e(q);
    if fq.is_empty() {
        return Err(format!("„{q}“ ist kein Fenstername."));
    }
    let alias_classes: Vec<&str> = ALIASES
        .iter()
        .filter(|(words, _)| words.contains(&fq.as_str()))
        .flat_map(|(_, classes)| classes.iter().copied())
        .collect();

    let score = |c: &Client| -> u32 {
        let class = fold(&c.class);
        let short = fold(c.short_class());
        let title = fold(&c.title);
        let title_e = fold_e(&c.title);
        if short == fq || class == fq {
            100
        } else if class.contains(&fq) {
            80
        } else if alias_classes.iter().any(|a| class.contains(a)) {
            70
        } else if title.contains(&fq) || title_e.contains(&fq_e) {
            60
        } else {
            0
        }
    };
    let best = clients.iter().map(score).max().unwrap_or(0);
    if best == 0 {
        let known = clients
            .iter()
            .map(|c| format!("{} „{}“", c.short_class(), short_title(&c.title)))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("Kein Fenster passt zu „{q}“. Offen sind: {known}."));
    }
    let mut hits: Vec<&Client> = clients.iter().filter(|c| score(c) == best).collect();
    hits.sort_by_key(|c| c.focus_history_id);
    Ok((hits[0], hits.len()))
}

pub fn short_title(t: &str) -> String {
    if t.chars().count() > 60 {
        t.chars().take(57).collect::<String>() + "…"
    } else {
        t.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hypr::WorkspaceRef;

    fn themes() -> Vec<String> {
        [
            "arkon",
            "fragmentraumer",
            "haluter",
            "kugelraumer",
            "mausbiber",
            "sol",
            "sonnensechseck",
            "space-jet",
            "stardust",
            "terrania",
            "tiefseekuppel",
            "wanderer",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }

    #[test]
    fn theme_names_tolerant() {
        let t = themes();
        assert_eq!(match_theme("Sol", &t).unwrap(), "sol");
        assert_eq!(match_theme("SOL", &t).unwrap(), "sol");
        assert_eq!(match_theme("Space Jet", &t).unwrap(), "space-jet");
        assert_eq!(match_theme("Fragmenträumer", &t).unwrap(), "fragmentraumer");
        assert_eq!(match_theme("Kugelraeumer", &t).unwrap(), "kugelraumer");
        assert_eq!(match_theme("Halüter", &t).unwrap(), "haluter");
        assert_eq!(match_theme("Terania", &t).unwrap(), "terrania");
        assert_eq!(match_theme("Sonnen", &t).unwrap(), "sonnensechseck");
        assert_eq!(match_theme("tiefsee", &t).unwrap(), "tiefseekuppel");
        assert!(match_theme("blau", &t).is_err());
        // "so" is a prefix of sol and sonnensechseck: ambiguous
        assert!(match_theme("so", &t).is_err());
    }

    fn client(addr: &str, class: &str, title: &str, hist: i64) -> Client {
        Client {
            address: addr.into(),
            class: class.into(),
            title: title.into(),
            workspace: WorkspaceRef {
                id: 1,
                name: "1".into(),
            },
            monitor: 0,
            floating: false,
            fullscreen: 0,
            grouped: vec![],
            focus_history_id: hist,
            pid: 1,
            mapped: true,
            hidden: false,
        }
    }

    #[test]
    fn windows_by_class_alias_title() {
        let c = vec![
            client("0xa", "brave-browser", "Neuer Tab - Brave", 2),
            client("0xb", "com.mitchellh.ghostty", "machine: archentic", 0),
            client(
                "0xc",
                "google-chrome",
                "DER SPIEGEL | Online-Nachrichten",
                3,
            ),
            client("0xd", "com.mitchellh.ghostty", "htop", 1),
        ];
        assert_eq!(resolve_window(&c, "Brave").unwrap().0.address, "0xa");
        assert_eq!(resolve_window(&c, "ghostty").unwrap(), (&c[1], 2));
        assert_eq!(resolve_window(&c, "Terminal").unwrap().0.address, "0xb");
        assert_eq!(resolve_window(&c, "Spiegel").unwrap().0.address, "0xc");
        assert_eq!(resolve_window(&c, "htop").unwrap().0.address, "0xd");
        assert_eq!(resolve_window(&c, "0xD").unwrap().0.address, "0xd");
        assert_eq!(resolve_window(&c, "browser").unwrap().0.address, "0xa");
        assert!(resolve_window(&c, "Thunderbird").is_err());
    }

    impl PartialEq for Client {
        fn eq(&self, o: &Self) -> bool {
            self.address == o.address
        }
    }
    impl Eq for Client {}
}
