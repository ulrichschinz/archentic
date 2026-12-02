//! Turn a tool name into a short German sentence for `working` ("what is happening").

/// Plain German words for what a tool does, e.g. `Bash` → "Ich führe einen Befehl aus".
pub fn describe(tool: &str) -> String {
    let text = match tool {
        "Bash" | "BashOutput" => "Ich führe einen Befehl aus",
        "KillShell" | "KillBash" => "Ich beende einen Befehl",
        "Read" => "Ich lese eine Datei",
        "Write" => "Ich schreibe eine Datei",
        "Edit" | "MultiEdit" | "NotebookEdit" => "Ich ändere eine Datei",
        "Glob" | "Grep" | "LS" => "Ich suche in Dateien",
        "WebSearch" => "Ich suche im Netz",
        "WebFetch" => "Ich lese eine Webseite",
        "Task" | "Agent" => "Ich gebe eine Teilaufgabe ab",
        "TodoWrite" => "Ich plane die nächsten Schritte",
        "ToolSearch" => "Ich hole mir das passende Werkzeug",
        "Skill" => "Ich schlage nach, wie das geht",
        "mcp__archentic__now" => "Ich schaue auf die Uhr",
        "mcp__archentic__action_log" => "Ich schaue in mein Protokoll",
        "mcp__archentic__snapshots" => "Ich schaue in die Sicherungen",
        "mcp__archentic__restore_from_snapshot" => "Ich hole etwas aus einer Sicherung zurück",
        "mcp__archentic__settings" => "Ich schaue in meine Einstellungen",
        other => {
            // mcp__<server>__<tool> → the tool part reads better
            let short = other.rsplit("__").next().unwrap_or(other);
            return format!("Ich benutze {short}");
        }
    };
    text.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_tools() {
        assert_eq!(describe("Bash"), "Ich führe einen Befehl aus");
        assert_eq!(describe("WebSearch"), "Ich suche im Netz");
        assert_eq!(describe("mcp__archentic__now"), "Ich schaue auf die Uhr");
        assert_eq!(describe("ToolSearch"), "Ich hole mir das passende Werkzeug");
    }

    #[test]
    fn fallback() {
        assert_eq!(describe("Frobnicate"), "Ich benutze Frobnicate");
        assert_eq!(describe("mcp__weather__forecast"), "Ich benutze forecast");
    }
}
