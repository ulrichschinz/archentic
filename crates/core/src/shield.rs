//! r6, phase B: the shield. A search over a folder that holds a secrets folder (`grep -r psk ~`,
//! `find ~ -name x.png`, `rg foo` in an unknown working directory) is not denied but run
//! shielded: the guardian rewrites the Bash command to `archyctl shield -- '<command>'`, and
//! `archyctl shield` runs it in a bubblewrap sandbox in which
//!
//! - the whole file system is read-only (`--ro-bind / /`), so nothing can be written;
//! - every known secrets folder (`guardian.toml`, `secret_dirs`) is an empty read-only tmpfs and
//!   every secrets file (`secrets.env`) an empty file, under the configured and the canonical
//!   path, so symbolic links, `-L`, `cd` and relative paths all meet empty places;
//! - `/dev` is a minimal one (no disks), `/run/user/<uid>` is empty (no D-Bus, no systemd-run),
//!   there is no network and the environment is cleared but for a few variables.
//!
//! Only commands of a small grammar ([`qualifies`]) are shielded: searches (`find`, `fd`, `rg`,
//! `grep`, `ls`, `du`, `tree`, …), pipes into programs that only filter or count lines, `xargs`
//! and `-exec` only with programs that read. Everything else over such a folder stays denied.
//!
//! This module holds the pure logic (grammar, quoting, masks, the bubblewrap arguments) and the
//! preflight; `archyctl shield` runs it.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::guardian::Env;

/// What `archyctl shield` writes to its own stderr after the command, when a mask lies in the
/// searched area: the model must not claim it searched everything.
pub const TRAILER_DE: &str = "[archentic-Wächter] Abgeschirmt gesucht: die Geheimnis-Ordner und \
die Schlüsseldatei erscheinen leer, Laufwerke unter /dev fehlen. Treffer dort fehlen absichtlich \
– sag nicht, du hättest alles durchsucht.";

/// What `archyctl shield` writes when the sandbox cannot be set up (exit code [`FAILED_EXIT`]).
pub const FAILED_DE: &str =
    "[archentic-Wächter] Abschirmung ließ sich nicht starten, nichts gesucht.";

/// Exit code of `archyctl shield` when nothing ran.
pub const FAILED_EXIT: u8 = 126;

/// The program that sets up the sandbox.
pub const BWRAP: &str = "bwrap";

/// Where `archyctl` is installed by `scripts/install.sh`, relative to the home directory.
const ARCHYCTL_IN_HOME: &str = ".local/bin/archyctl";
/// Where the Arch package puts the programs, and what belongs to them.
const PACKAGE_BIN: &str = "/usr/bin";
const PACKAGE_CLAUDE: &str = "/usr/lib/archentic/claude";

/// Does this process run from the Arch package? Then its sister programs do too. The thinker
/// decides the same way by its own place (`thinker.py`, `shield_prefix`).
fn from_package() -> bool {
    static YES: OnceLock<bool> = OnceLock::new();
    *YES.get_or_init(|| std::env::current_exe().is_ok_and(|p| is_package_program(&p)))
}

fn is_package_program(exe: &Path) -> bool {
    exe.parent() == Some(Path::new(PACKAGE_BIN))
}

fn archyctl_at(home: &str, package: bool) -> String {
    if package {
        format!("{PACKAGE_BIN}/archyctl")
    } else {
        format!("{}/{ARCHYCTL_IN_HOME}", home.trim_end_matches('/'))
    }
}

/// The absolute path of the installed `archyctl`.
pub fn archyctl_path(home: &str) -> String {
    archyctl_at(home, from_package())
}

/// The Claude Code program: the person's own, in the package else the one the thinker brings.
pub fn claude_path(home: &str) -> String {
    let own = format!("{}/.local/bin/claude", home.trim_end_matches('/'));
    if from_package() && !Path::new(&own).exists() {
        PACKAGE_CLAUDE.into()
    } else {
        own
    }
}

/// The prefix of a shielded command: `/home/<user>/.local/bin/archyctl shield -- `, from the
/// package `/usr/bin/archyctl shield -- `.
pub fn prefix(home: &str) -> String {
    format!("{} shield -- ", archyctl_path(home))
}

/// One shell word in single quotes (a `'` becomes `'\''`). Always quoted, so the thinker can
/// check a rewrite byte for byte.
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The shielded form of `cmd`: `prefix + quote(cmd)`.
pub fn wrap(prefix: &str, cmd: &str) -> String {
    format!("{prefix}{}", quote(cmd))
}

/// The prefix of a shielded command the agent may write itself, with `archyctl` from `$PATH`.
pub const BARE_PREFIX: &str = "archyctl shield -- ";

/// The command inside a shielded one, if `cmd` is `prefix + one single-quoted word` (as
/// [`wrap`] builds it) or the same with a bare `archyctl` ([`BARE_PREFIX`]).
/// `unwrap(home, wrap(prefix(home), x)) == Some(x)` for every `x`.
pub fn unwrap(home: &str, cmd: &str) -> Option<String> {
    unwrap_with(&prefix(home), cmd).or_else(|| unwrap_with(BARE_PREFIX, cmd))
}

/// The command inside `prefix + one single-quoted word`.
pub fn unwrap_with(prefix: &str, cmd: &str) -> Option<String> {
    unquote_single(cmd.strip_prefix(prefix)?)
}

/// The value of a word made of single-quoted parts joined by `\'` (what [`quote`] writes).
fn unquote_single(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = s;
    let mut parts = 0;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("\\'") {
            out.push('\'');
            rest = r;
        } else {
            let r = rest.strip_prefix('\'')?;
            let end = r.find('\'')?;
            out.push_str(&r[..end]);
            rest = &r[end + 1..];
        }
        parts += 1;
    }
    (parts > 0).then_some(out)
}

// ---- the grammar ----

/// A token of a command line (see [`lex`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// A word, quotes removed (`'-exec'` is `-exec`).
    Word(String),
    /// `|`, `|&`, `||`, `&&`, `;`, newline (as `;`), `&`, or a redirection (`>`, `2>`, `&>`,
    /// `>>`, `2>&`, `<`, …).
    Op(String),
}

/// Split a command line into words and operators, like a POSIX shell does for the parts the
/// shield allows. Refuses (with a German reason) what the shield never runs: command
/// substitution, process substitution, here-documents, subshells and glob qualifiers, comments,
/// open quotes.
pub fn lex(cmd: &str) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let mut word = String::new();
    // the word has started (an empty quoted word `''` is a word too)
    let mut in_word = false;
    // the word so far was quoted (then `2>` is no redirection of fd 2)
    let mut quoted = false;
    let c: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    let flush = |out: &mut Vec<Token>, word: &mut String, in_word: &mut bool, quoted: &mut bool| {
        if *in_word {
            out.push(Token::Word(std::mem::take(word)));
        }
        *in_word = false;
        *quoted = false;
    };
    while i < c.len() {
        let ch = c[i];
        match ch {
            ' ' | '\t' => {
                flush(&mut out, &mut word, &mut in_word, &mut quoted);
                i += 1;
            }
            '\n' => {
                flush(&mut out, &mut word, &mut in_word, &mut quoted);
                out.push(Token::Op(";".into()));
                i += 1;
            }
            '\'' => {
                let end = c[i + 1..]
                    .iter()
                    .position(|&x| x == '\'')
                    .ok_or("offenes Anführungszeichen")?;
                word.extend(&c[i + 1..i + 1 + end]);
                in_word = true;
                quoted = true;
                i += end + 2;
            }
            '"' => {
                i += 1;
                loop {
                    let Some(&x) = c.get(i) else {
                        return Err("offenes Anführungszeichen".into());
                    };
                    match x {
                        '"' => break,
                        '\\' if matches!(c.get(i + 1), Some('"' | '\\' | '$' | '`')) => {
                            word.push(c[i + 1]);
                            i += 2;
                            continue;
                        }
                        '`' => return Err("Befehlsersetzung (`…`)".into()),
                        '$' if c.get(i + 1) == Some(&'(') => {
                            return Err("Befehlsersetzung ($(…))".into());
                        }
                        _ => word.push(x),
                    }
                    i += 1;
                }
                in_word = true;
                quoted = true;
                i += 1;
            }
            '\\' => {
                match c.get(i + 1) {
                    Some('\n') => {}
                    Some(&x) => {
                        word.push(x);
                        in_word = true;
                        quoted = true;
                    }
                    None => return Err("Backslash am Ende".into()),
                }
                i += 2;
            }
            '`' => return Err("Befehlsersetzung (`…`)".into()),
            '$' if c.get(i + 1) == Some(&'(') => return Err("Befehlsersetzung ($(…))".into()),
            '(' | ')' => return Err("Unterschale oder Glob-Qualifier ( … )".into()),
            '#' if !in_word => return Err("Kommentar (#)".into()),
            // `{-exec,rm}` would become `-exec rm` in the shell; `{}` (find, xargs) is a word
            '{' if c.get(i + 1) != Some(&'}') => {
                return Err("Klammer-Erweiterung ({…,…})".into());
            }
            '|' => {
                flush(&mut out, &mut word, &mut in_word, &mut quoted);
                let op = match c.get(i + 1) {
                    Some('|') => "||",
                    Some('&') => "|&",
                    _ => "|",
                };
                out.push(Token::Op(op.into()));
                i += op.len();
            }
            ';' => {
                flush(&mut out, &mut word, &mut in_word, &mut quoted);
                out.push(Token::Op(";".into()));
                i += 1;
            }
            '&' => {
                flush(&mut out, &mut word, &mut in_word, &mut quoted);
                let op = match (c.get(i + 1), c.get(i + 2)) {
                    (Some('&'), _) => "&&",
                    (Some('>'), Some('>')) => "&>>",
                    (Some('>'), _) => "&>",
                    _ => "&",
                };
                out.push(Token::Op(op.into()));
                i += op.len();
            }
            '<' => {
                if matches!(c.get(i + 1), Some('<' | '(')) {
                    return Err("Here-Doc oder Prozessersetzung (<<, <(…))".into());
                }
                flush(&mut out, &mut word, &mut in_word, &mut quoted);
                out.push(Token::Op("<".into()));
                i += 1;
            }
            '>' => {
                // `2>`: the digits before belong to the redirection
                let fd = if in_word && !quoted && word.chars().all(|d| d.is_ascii_digit()) {
                    in_word = false;
                    std::mem::take(&mut word)
                } else {
                    flush(&mut out, &mut word, &mut in_word, &mut quoted);
                    String::new()
                };
                let (op, len) = match c.get(i + 1) {
                    Some('>') => (">>", 2),
                    Some('&') => (">&", 2),
                    Some('|') => (">", 2),
                    Some('(') => return Err("Prozessersetzung (>(…))".into()),
                    _ => (">", 1),
                };
                out.push(Token::Op(format!("{fd}{op}")));
                i += len;
            }
            _ => {
                word.push(ch);
                in_word = true;
                i += 1;
            }
        }
    }
    flush(&mut out, &mut word, &mut in_word, &mut quoted);
    Ok(out)
}

/// Programs a shielded pipeline may start with: searches, and `cd`/`pwd`/`echo`/`true`.
const SEARCH: [&str; 18] = [
    "find", "bfs", "fd", "fdfind", "rg", "grep", "egrep", "fgrep", "ugrep", "ug", "ag", "ack",
    "ls", "du", "tree", "cd", "pwd", "echo",
];
/// Programs that may follow a pipe: they filter, count or show what they get.
const PIPE: [&str; 20] = [
    "head", "tail", "sort", "uniq", "wc", "cut", "tr", "nl", "column", "file", "stat", "cat",
    "grep", "egrep", "fgrep", "rg", "ugrep", "ug", "xargs", "true",
];
/// Programs `xargs`, `find -exec` and `fd -x` may run: they only read.
const READ_LIST: [&str; 11] = [
    "cat", "head", "tail", "grep", "egrep", "fgrep", "rg", "file", "stat", "ls", "wc",
];

/// Redirections a shielded command may use: output to `/dev/null` and between stdout and stderr.
fn allowed_redirection(op: &str, target: &str) -> bool {
    match op {
        ">" | "1>" | "2>" | "&>" | ">>" | "1>>" | "2>>" | "&>>" => target == "/dev/null",
        ">&" | "1>&" => target == "2",
        "2>&" => target == "1",
        _ => false,
    }
}

/// The last component of a program word, or `None` for a program given by a path other than
/// `/usr/bin/…` or `/bin/…` (`./grep` would run a script of the working directory).
fn program_name(w: &str) -> Option<&str> {
    if !w.contains('/') {
        return Some(w);
    }
    let name = w.rsplit('/').next()?;
    (w == format!("/usr/bin/{name}") || w == format!("/bin/{name}")).then_some(name)
}

/// Can `cmd` run shielded? `Err` gives the reason (German, for the model) why not.
///
/// The grammar: simple commands joined by `|`, `;`, `&&`, `||` and newlines; a pipeline starts
/// with a search ([`SEARCH`]); after a pipe only programs that filter or count ([`PIPE`]);
/// `xargs`, `find -exec` and `fd -x` only with a program that reads ([`READ_LIST`]);
/// redirections only to `/dev/null` and between stdout and stderr; no variable assignments, no
/// `$(…)`, backticks, `<(…)`, here-documents, subshells or a trailing `&`.
pub fn qualifies(cmd: &str) -> Result<(), String> {
    let tokens = lex(cmd)?;
    let mut stage: Vec<String> = Vec::new();
    let mut pos = 0;
    let mut any = false;
    let mut i = 0;
    while i <= tokens.len() {
        match tokens.get(i) {
            Some(Token::Word(w)) => stage.push(w.clone()),
            Some(Token::Op(op)) if op == "&" => {
                return Err("läuft im Hintergrund (&)".into());
            }
            Some(Token::Op(op)) if op.contains(['>', '<']) => {
                let Some(Token::Word(target)) = tokens.get(i + 1) else {
                    return Err("Umleitung ohne Ziel".into());
                };
                if !allowed_redirection(op, target) {
                    return Err(format!(
                        "schreibt in eine Datei oder liest aus einer ({op}{target})"
                    ));
                }
                i += 1;
            }
            other => {
                // end of a simple command: `|`, `|&`, `;`, `&&`, `||` or the end
                let piped = matches!(other, Some(Token::Op(op)) if op == "|" || op == "|&");
                if stage.is_empty() {
                    if piped || pos > 0 {
                        return Err("leerer Befehl in einer Pipe".into());
                    }
                } else {
                    check_simple(&stage, pos)?;
                    any = true;
                }
                stage.clear();
                pos = if piped { pos + 1 } else { 0 };
            }
        }
        i += 1;
    }
    if !any {
        return Err("kein Befehl".into());
    }
    Ok(())
}

/// One simple command at position `pos` of its pipeline.
fn check_simple(words: &[String], pos: usize) -> Result<(), String> {
    let first = &words[0];
    if let Some(eq) = first.find('=')
        && first[..eq]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && eq > 0
    {
        return Err("Variablenzuweisung vor dem Befehl".into());
    }
    let Some(program) = program_name(first) else {
        return Err(format!("{first} ist kein bekanntes Suchprogramm"));
    };
    let allowed = if pos == 0 {
        SEARCH.contains(&program)
    } else {
        PIPE.contains(&program)
    };
    if !allowed {
        return Err(if pos == 0 {
            format!("{program} ist kein Suchprogramm")
        } else {
            format!("{program} nach einer Pipe ist mehr als Filtern oder Zählen")
        });
    }
    check_program(program, &words[1..])
}

/// The options of one program that would run or write something.
fn check_program(program: &str, args: &[String]) -> Result<(), String> {
    let has = |p: &str| {
        args.iter()
            .any(|a| a == p || a.starts_with(&format!("{p}=")))
    };
    if args.iter().any(|a| a.starts_with("--pager")) {
        return Err(format!("{program} --pager startet ein anderes Programm"));
    }
    match program {
        "find" | "bfs" => {
            for (k, a) in args.iter().enumerate() {
                if matches!(a.as_str(), "-delete" | "-fls" | "-ok" | "-okdir")
                    || a.starts_with("-fprint")
                {
                    return Err(format!("find {a} löscht, schreibt oder fragt"));
                }
                if matches!(a.as_str(), "-exec" | "-execdir") {
                    let rest = &args[k + 1..];
                    let end = rest
                        .iter()
                        .position(|w| w == ";" || w == "+")
                        .unwrap_or(rest.len());
                    exec_reads(&format!("find {a}"), &rest[..end])?;
                }
            }
        }
        "fd" | "fdfind" => {
            for (k, a) in args.iter().enumerate() {
                if a.starts_with("--exec=") || a.starts_with("--exec-batch=") {
                    return Err(format!("fd {a}"));
                }
                let short_exec = a.strip_prefix('-').is_some_and(|f| {
                    !f.starts_with('-')
                        && !f.is_empty()
                        && f.chars().all(|c| c.is_ascii_alphanumeric())
                        && f.contains(['x', 'X'])
                });
                if short_exec || a == "--exec" || a == "--exec-batch" {
                    let rest = &args[k + 1..];
                    let end = rest.iter().position(|w| w == ";").unwrap_or(rest.len());
                    exec_reads(&format!("fd {a}"), &rest[..end])?;
                }
            }
        }
        "rg" => {
            if has("--pre") || has("--search-zip-cmd") {
                return Err("rg --pre startet ein anderes Programm".into());
            }
        }
        "grep" | "egrep" | "fgrep" | "ugrep" | "ug" => {
            // inside the shield `grep` is ugrep, as in Claude Code ([`SHELL_PRELUDE`])
            if let Some(a) = args.iter().find(|a| {
                [
                    "--filter",
                    "--view",
                    "--format-open",
                    "--config",
                    "--save-config",
                    "---",
                ]
                .iter()
                .any(|o| a.starts_with(o))
                    || (a.starts_with("-@"))
            }) {
                return Err(format!("{program} {a} startet ein anderes Programm"));
            }
        }
        "sort" => {
            if has("--compress-program") {
                return Err("sort --compress-program startet ein anderes Programm".into());
            }
        }
        "xargs" => return check_xargs(args),
        "cd" if args.len() > 1 => return Err("cd mit mehr als einem Ziel".into()),
        _ => {}
    }
    Ok(())
}

/// `-exec` and friends only with a program of [`READ_LIST`], and only with options of it that
/// run nothing else (`-exec rg --pre x` is refused). `command`: the program and its words up to
/// the terminator.
fn exec_reads(what: &str, command: &[String]) -> Result<(), String> {
    match command.first().and_then(|p| program_name(p)) {
        Some(p) if READ_LIST.contains(&p) => check_program(p, &command[1..]),
        _ => Err(format!("{what} nur mit {}", READ_LIST.join(", "))),
    }
}

/// Options of `xargs` that take the next word as their value.
const XARGS_VALUE_OPTIONS: [&str; 16] = [
    "-a",
    "-d",
    "-E",
    "-I",
    "-L",
    "-n",
    "-P",
    "-s",
    "--arg-file",
    "--delimiter",
    "--eof",
    "--replace",
    "--max-lines",
    "--max-args",
    "--max-procs",
    "--max-chars",
];

/// `xargs` only in front of a program that reads (without one it runs `echo`).
fn check_xargs(args: &[String]) -> Result<(), String> {
    let mut k = 0;
    while k < args.len() {
        let a = args[k].as_str();
        if a == "--process-slot-var" || a.starts_with("--process-slot-var=") {
            return Err("xargs --process-slot-var".into());
        }
        if XARGS_VALUE_OPTIONS.contains(&a) {
            k += 2;
        } else if a.starts_with('-') && a != "-" {
            k += 1;
        } else {
            let Some(p) = program_name(a).filter(|p| READ_LIST.contains(p)) else {
                return Err(format!("xargs nur mit {}", READ_LIST.join(", ")));
            };
            return check_program(p, &args[k + 1..]);
        }
    }
    Ok(())
}

// ---- the sandbox ----

/// One place the sandbox hides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mask {
    /// A directory: an empty read-only tmpfs.
    Dir(String),
    /// A file: an empty read-only file.
    File(String),
}

impl Mask {
    pub fn path(&self) -> &str {
        match self {
            Mask::Dir(p) | Mask::File(p) => p,
        }
    }
}

/// The masks of `env`: every secrets directory and secrets file, under its configured and its
/// canonical path (a symbolic link leads to the same empty place). Paths that do not exist are
/// left out (there is nothing to hide, and bubblewrap cannot mount on them).
pub fn masks(env: &Env) -> Vec<Mask> {
    let mut out: Vec<Mask> = Vec::new();
    let targets = env
        .secret_dirs
        .iter()
        .chain(env.secret_files.iter())
        .map(String::as_str);
    for configured in targets {
        let real = std::fs::canonicalize(configured)
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        for p in [Some(configured.to_string()), real].into_iter().flatten() {
            // what is there decides (a "file" that is a directory is masked as one)
            let Ok(meta) = std::fs::metadata(&p) else {
                continue;
            };
            let m = if meta.is_dir() {
                Mask::Dir(p)
            } else {
                Mask::File(p)
            };
            if !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out
}

/// The shell that runs the command inside: `zsh -f` when the person's shell is zsh (Claude
/// Code runs the model's commands in it, so `~/**/x` and "no matches found" behave the same),
/// else bash.
pub fn shell_argv(shell: Option<&str>) -> Vec<String> {
    match shell {
        Some(s) if s.starts_with('/') && s.rsplit('/').next() == Some("zsh") => {
            vec![s.to_string(), "-f".into(), "-c".into()]
        }
        _ => vec!["/bin/bash".into(), "-c".into()],
    }
}

/// Shell functions defined before the command runs: `grep` is ugrep as in Claude Code's own
/// shell (which runs its bundled ugrep for `grep`: ignore files, skip binaries and `.git`), so
/// a shielded `grep -r` finds the same and is as fast. Options that make ugrep start other
/// programs fall back to GNU grep (and are refused by [`qualifies`] anyway). `claude`: the
/// absolute path of the Claude Code program (from the user's home in `/etc/passwd`).
pub fn shell_prelude(claude: &str) -> String {
    let claude = quote(claude);
    format!(
        "grep() {{\n\
         \x20 for _a in \"$@\"; do case \"$_a\" in -*-filter*|-*-pager*|-*-view*|-*-format-open*|\
         -*-config*|---*|-@*|-*-save-config*|-[Zz]*|-[!-]*[Zz]*|--null|--null-data) \
         command grep \"$@\"; return;; esac; done\n\
         \x20 if [ -x {claude} ]; then (exec -a ugrep {claude} -G --ignore-files --hidden -I \
         --encoding=UTF-8 --exclude-dir=.git --exclude-dir=.svn --exclude-dir=.hg \
         --exclude-dir=.bzr --exclude-dir=.jj --exclude-dir=.sl \"$@\")\n\
         \x20 else command grep \"$@\"; fi\n\
         }}\n"
    )
}

/// The variables the command inside keeps (the rest of the environment is cleared, so no key
/// in a variable reaches it, nor `/proc/self/environ`).
pub fn kept_env(vars: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    vars.into_iter()
        .filter(|(k, _)| {
            matches!(
                k.as_str(),
                "PATH" | "HOME" | "USER" | "LOGNAME" | "LANG" | "LANGUAGE" | "TERM" | "TZ"
            ) || k.starts_with("LC_")
        })
        .collect()
}

/// Everything the sandbox needs besides the masks.
#[derive(Debug, Clone)]
pub struct Sandbox {
    /// The working directory inside (the same as outside).
    pub cwd: String,
    pub uid: u32,
    /// [`shell_argv`].
    pub shell: Vec<String>,
    /// [`kept_env`].
    pub env: Vec<(String, String)>,
    /// A file descriptor bubblewrap writes its JSON status to (`child-pid`, `exit-code`).
    pub status_fd: Option<i32>,
    /// [`shell_prelude`], run before the command in the same shell (empty: none).
    pub prelude: String,
}

/// The arguments of `bwrap` (without the program name). `file_fds`: one readable descriptor
/// with no data per [`Mask::File`], in order (`--ro-bind-data`; `/dev/null` cannot be bound,
/// the sandbox mounts with `nodev`).
pub fn bwrap_argv(masks: &[Mask], file_fds: &[i32], sandbox: &Sandbox, cmd: &str) -> Vec<String> {
    let run_user = format!("/run/user/{}", sandbox.uid);
    let mut a: Vec<String> = [
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        &run_user,
        "--remount-ro",
        &run_user,
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for (k, v) in &sandbox.env {
        a.extend(["--setenv".into(), k.clone(), v.clone()]);
    }
    let mut fds = file_fds.iter();
    for m in masks {
        match m {
            Mask::Dir(p) => a.extend([
                "--tmpfs".into(),
                p.clone(),
                "--remount-ro".into(),
                p.clone(),
            ]),
            Mask::File(p) => {
                if let Some(fd) = fds.next() {
                    a.extend(["--ro-bind-data".into(), fd.to_string(), p.clone()]);
                }
            }
        }
    }
    if let Some(fd) = sandbox.status_fd {
        a.extend(["--json-status-fd".into(), fd.to_string()]);
    }
    a.extend(["--chdir".into(), sandbox.cwd.clone(), "--".into()]);
    a.extend(sandbox.shell.iter().cloned());
    a.push(format!("{}{cmd}", sandbox.prelude));
    a
}

/// Does bubblewrap work here (user namespaces allowed, the program installed)? Runs `/bin/true`
/// in the same kind of sandbox once.
pub fn preflight() -> bool {
    std::process::Command::new(BWRAP)
        .args([
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--",
            "/bin/true",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// [`preflight`], once per process.
pub fn preflight_cached() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(preflight)
}

/// Can the guardian rewrite to the shield on this machine: `archyctl` installed where the
/// prefix points and bubblewrap working.
pub fn usable(home: &str) -> bool {
    Path::new(&archyctl_path(home)).is_file() && preflight_cached()
}

/// Should `archyctl shield` print [`TRAILER_DE`]? When a mask lies at or below the working
/// directory or below a word of the command that is an existing directory (a glob word counts
/// with its literal directory part), or when a word names a variable it cannot resolve.
/// Over-reporting is fine.
pub fn trailer_needed(masks: &[Mask], cwd: &str, home: &str, cmd: &str) -> bool {
    let below = |dir: &Path| {
        let Ok(dir) = std::fs::canonicalize(dir) else {
            return false;
        };
        masks.iter().any(|m| {
            let p = Path::new(m.path());
            p.starts_with(&dir) || std::fs::canonicalize(p).is_ok_and(|real| real.starts_with(&dir))
        })
    };
    if below(Path::new(cwd)) {
        return true;
    }
    let Ok(tokens) = lex(cmd) else {
        return true;
    };
    // a search that follows symbolic links may meet a mask from anywhere
    let follows = tokens.iter().any(|t| {
        let Token::Word(w) = t else {
            return false;
        };
        w == "-follow"
            || w.starts_with("--follow")
            || w.starts_with("--dereference")
            || w.strip_prefix('-').is_some_and(|f| {
                !f.starts_with('-')
                    && f.chars().all(|c| c.is_ascii_alphanumeric())
                    && f.contains(['L', 'R'])
            })
    });
    if follows && !masks.is_empty() {
        return true;
    }
    for t in tokens {
        let Token::Word(w) = t else {
            continue;
        };
        let w = w.split_once('=').map_or(w.as_str(), |(_, v)| v).to_string();
        let expanded = if let Some(rest) = w
            .strip_prefix('~')
            .filter(|r| r.is_empty() || r.starts_with('/'))
        {
            format!("{home}{rest}")
        } else if let Some(rest) = w
            .strip_prefix("$HOME")
            .or_else(|| w.strip_prefix("${HOME}"))
        {
            format!("{home}{rest}")
        } else {
            w.clone()
        };
        if expanded.contains('$') {
            return true;
        }
        // the literal directory part of a glob
        let literal: Vec<&str> = expanded
            .split('/')
            .take_while(|c| !c.contains(['*', '?', '[', '{']))
            .collect();
        let literal = literal.join("/");
        let path: PathBuf = if literal.is_empty() && expanded.starts_with('/') {
            PathBuf::from("/")
        } else if literal.starts_with('/') {
            PathBuf::from(&literal)
        } else {
            Path::new(cwd).join(&literal)
        };
        if path.is_dir() && below(&path) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/u";

    #[test]
    fn the_package_uses_its_own_programs() {
        assert!(is_package_program(Path::new("/usr/bin/archentic-core")));
        assert!(!is_package_program(Path::new(
            "/home/u/.local/bin/archentic-core"
        )));
        assert!(!is_package_program(Path::new(
            "/usr/local/bin/archentic-core"
        )));
        assert_eq!(archyctl_at("/home/u/", true), "/usr/bin/archyctl");
        assert_eq!(
            archyctl_at("/home/u/", false),
            "/home/u/.local/bin/archyctl"
        );
    }

    #[test]
    fn wrap_and_unwrap_round_trip() {
        let p = prefix(HOME);
        assert_eq!(p, "/home/u/.local/bin/archyctl shield -- ");
        for cmd in [
            "",
            "grep -r psk ~",
            "find ~ -name '*.png' -print",
            "echo \"it's\" 'a' \\'b\\'",
            "rg 'ä€😀' ~/Bilder\nls -la",
            "'''",
            "a'\\''b",
            "x\\",
            "  spaces  ",
            "\t$HOME `x` $(y)",
        ] {
            let w = wrap(&p, cmd);
            assert!(w.starts_with(&p));
            assert_eq!(unwrap(HOME, &w).as_deref(), Some(cmd), "{w}");
            // what the shell makes of the quoted word is the command again
            let toks = lex(&quote(cmd));
            if let Ok(t) = toks {
                assert_eq!(t, vec![Token::Word(cmd.to_string())], "{cmd:?}");
            }
        }
        // generated strings: every byte pattern of quotes, backslashes, newlines and UTF-8
        let alphabet = ['\'', '\\', '"', '\n', 'a', ' ', 'ü', '$', '`', '*'];
        let mut seed: u64 = 7;
        for _ in 0..2000 {
            let mut s = String::new();
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let len = (seed >> 59) as usize;
            for k in 0..len {
                let r = (seed >> (k * 3 % 50)) as usize;
                s.push(alphabet[r % alphabet.len()]);
            }
            assert_eq!(
                unwrap(HOME, &wrap(&p, &s)).as_deref(),
                Some(s.as_str()),
                "{s:?}"
            );
        }
        // the bare program name is accepted too; anything else around it is not
        assert_eq!(
            unwrap(HOME, "archyctl shield -- 'ls'").as_deref(),
            Some("ls")
        );
        assert_eq!(unwrap(HOME, "archyctl shield -- 'ls' ; cat x"), None);
        assert_eq!(unwrap(HOME, "archyctl shield -- ls"), None);
        assert_eq!(unwrap(HOME, "/tmp/archyctl shield -- 'ls'"), None);
        assert_eq!(unwrap(HOME, &format!("{p}'ls'x")), None);
    }

    #[test]
    fn lexer() {
        let w = |s: &str| Token::Word(s.into());
        let o = |s: &str| Token::Op(s.into());
        assert_eq!(
            lex("find ~ -name '*.png' 2>/dev/null | head -5").unwrap(),
            vec![
                w("find"),
                w("~"),
                w("-name"),
                w("*.png"),
                o("2>"),
                w("/dev/null"),
                o("|"),
                w("head"),
                w("-5")
            ]
        );
        assert_eq!(
            lex("rg -n \"a b\" x 2>&1 && ls").unwrap(),
            vec![
                w("rg"),
                w("-n"),
                w("a b"),
                w("x"),
                o("2>&"),
                w("1"),
                o("&&"),
                w("ls")
            ]
        );
        assert_eq!(
            lex("echo '2'>x").unwrap(),
            vec![w("echo"), w("2"), o(">"), w("x")]
        );
        assert!(lex("echo $(id)").is_err());
        assert!(lex("echo \"$(id)\"").is_err());
        assert!(lex("echo `id`").is_err());
        assert!(lex("cat <(ls)").is_err());
        assert!(lex("cat <<EOF").is_err());
        assert!(lex("ls *(e:x:)").is_err());
        assert!(lex("ls 'x").is_err());
        assert!(lex("ls # x").is_err());
        // inside single quotes everything is literal
        assert_eq!(lex("rg '$(x)|`y`'").unwrap(), vec![w("rg"), w("$(x)|`y`")]);
        assert_eq!(lex("find . -name x\\ y").unwrap()[3], w("x y"));
        assert_eq!(lex("ls a#b").unwrap(), vec![w("ls"), w("a#b")]);
    }

    #[test]
    fn grammar() {
        for ok in [
            "grep -rn foo ~",
            "grep -r psk ~",
            "grep -R psk ~",
            "rg -l foo ~/projects",
            "rg -L psk ~",
            "rg foo",
            "find / -name x.png",
            "fd x.png ~",
            "fd -e png . ~ -x cat",
            "find ~ -type f | xargs cat",
            "find ~ -type f -print0 | xargs -0 -n 5 grep -l psk",
            "find ~ -name x -exec cat {} +",
            "find ~ -name x -execdir /usr/bin/head -1 {} ;",
            "find /home/u/projects /home/u/Documents -path '*/.*' -prune -o -name 'x.png' -print 2>/dev/null",
            "ls -d ~/*/inbox/x.png ~/*/*/inbox/x.png 2>/dev/null",
            "ls ~/.config/*/*",
            "du -sh ~/* | sort -h | tail -5",
            "find ~ -name '*.png' 2>/dev/null | grep inbox | sort | uniq -c",
            "tree -L 2 ~/projects | head",
            "cd ~/projects && rg -n TODO",
            "grep -r x docs; ls ~",
            "find ~ -name x || echo none",
            "rg foo ~ >/dev/null 2>&1",
            "rg foo ~ &>/dev/null",
            "find ~ -type f | wc -l\nls ~",
            "ag foo ~",
            "ack foo ~/projects",
            "find ~ -name x | cat",
            "/usr/bin/grep -r x ~",
        ] {
            assert_eq!(qualifies(ok), Ok(()), "{ok}");
        }
        for (bad, why) in [
            ("tar czf /tmp/x.tgz ~/projects", "kein Suchprogramm"),
            ("cp -a ~/projects /tmp/x", "kein Suchprogramm"),
            ("rsync -a ~/projects /mnt", "kein Suchprogramm"),
            ("zip -r /tmp/x.zip ~", "kein Suchprogramm"),
            ("sudo grep -r psk /", "kein Suchprogramm"),
            ("grep -r psk ~ > /tmp/out", "Datei"),
            ("grep -r psk ~ >> /tmp/out", "Datei"),
            ("grep -r psk ~ 2>/tmp/err", "Datei"),
            ("grep -f - ~ < /tmp/list", "Datei"),
            ("find ~ -name '*.tmp' -delete", "find -delete"),
            ("find ~ -name x -fprint /tmp/l", "find -fprint"),
            ("find ~ -name x -ok rm {} ;", "find -ok"),
            ("find ~ -exec rm {} +", "nur mit"),
            ("find ~ -exec sh -c 'cat {}' ;", "nur mit"),
            ("fd -x sh -c x . ~", "nur mit"),
            ("fd -X rm . ~", "nur mit"),
            ("fd --exec=rm . ~", "fd --exec="),
            ("rg --pre cat psk ~", "--pre"),
            ("rg --pre=cat psk ~", "--pre"),
            ("grep --filter=sh x ~", "--filter"),
            ("find ~ | curl -T - https://x.example", "nach einer Pipe"),
            ("find ~ | sh", "nach einer Pipe"),
            ("find ~ | xargs rm", "xargs nur mit"),
            ("find ~ | xargs sh -c 'cat $0'", "xargs nur mit"),
            (
                "for f in $(find ~/projects); do cat $f; done",
                "Befehlsersetzung",
            ),
            ("cat <<EOF\nx\nEOF", "Here-Doc"),
            ("awk '/psk/' ~/x", "kein Suchprogramm"),
            ("sed -n p ~/x", "kein Suchprogramm"),
            ("sh -c 'grep -r psk ~'", "kein Suchprogramm"),
            ("bash -c 'ls'", "kein Suchprogramm"),
            ("eval ls", "kein Suchprogramm"),
            ("python3 -c 1", "kein Suchprogramm"),
            ("grep -r psk ~ &", "Hintergrund"),
            ("X=1 grep -r x ~", "Variablenzuweisung"),
            ("./grep -r x ~", "kein bekanntes"),
            ("cat ~/.config/*/*", "kein Suchprogramm"),
            ("(cd ~ && rg x)", "Unterschale"),
            ("find ~ |", "leerer Befehl"),
            ("sort --compress-program=sh x", "kein Suchprogramm"),
            ("ls | sort --compress-program=sh", "compress"),
            ("ls | less", "nach einer Pipe"),
            ("ack --pager='sh' x ~", "--pager"),
            ("cd a b", "mehr als einem"),
            ("", "kein Befehl"),
        ] {
            let r = qualifies(bad);
            assert!(r.is_err(), "{bad} must not qualify");
            let msg = r.unwrap_err();
            assert!(
                msg.contains(why) || why.split(' ').all(|p| msg.contains(p)),
                "{bad}: {msg} (wanted {why})"
            );
        }
    }

    #[test]
    fn grammar_after_the_review() {
        for cmd in [
            "find ~ {-exec,rm} {} +",
            "rg psk ~ {--pre,x} cat",
            "{rg,psk,~}",
            "find ~ -name x -exec rg --pre /usr/bin/busctl x {} +",
            "find ~ -name x -execdir grep --filter=sh y {} \\;",
            "fd x ~ -x rg --pre /bin/sh y",
            "find ~ | xargs rg --pre sh y",
            "grep -r --view=sh x ~",
            "grep -r --format-open=x y ~",
            "grep -r --config=x y ~",
            "grep -r ---x y ~",
        ] {
            assert!(qualifies(cmd).is_err(), "{cmd}");
        }
        for cmd in [
            "find ~ -name x -exec grep -l y {} +",
            "find ~ -name x -exec grep -l y {} \\;",
            "find ~ -print0 | xargs -0 -I{} grep -l x {}",
            "fd -e md . ~ -x grep -l y",
        ] {
            assert_eq!(qualifies(cmd), Ok(()), "{cmd}");
        }
    }

    #[test]
    fn trailer_when_links_are_followed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let secrets = root.join("secrets");
        std::fs::create_dir(&secrets).unwrap();
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let m = vec![Mask::Dir(secrets.to_string_lossy().into_owned())];
        let cwd = elsewhere.to_string_lossy();
        let home = root.to_string_lossy();
        assert!(!trailer_needed(&m, &cwd, &home, "rg x /usr/share/doc"));
        assert!(trailer_needed(&m, &cwd, &home, "rg -L x /usr/share/doc"));
        assert!(trailer_needed(&m, &cwd, &home, "grep -R x /usr/share/doc"));
        assert!(trailer_needed(
            &m,
            &cwd,
            &home,
            "find -L /usr/share/doc -name x"
        ));
    }

    #[test]
    fn bwrap_arguments() {
        let masks = vec![
            Mask::Dir("/home/u/repo/secrets".into()),
            Mask::File("/home/u/.config/archentic/secrets.env".into()),
        ];
        let sb = Sandbox {
            cwd: "/home/u".into(),
            uid: 1000,
            shell: shell_argv(Some("/usr/bin/zsh")),
            env: kept_env([
                ("PATH".to_string(), "/usr/bin".to_string()),
                ("RUNWAY_API_KEY".to_string(), "k".to_string()),
                ("LC_ALL".to_string(), "C".to_string()),
            ]),
            status_fd: Some(9),
            prelude: String::new(),
        };
        let a = bwrap_argv(&masks, &[7], &sb, "rg x");
        let s = a.join(" ");
        assert!(
            s.starts_with(
                "--ro-bind / / --dev /dev --proc /proc --tmpfs /run/user/1000 --remount-ro \
             /run/user/1000 --unshare-all --die-with-parent --new-session --clearenv"
            ),
            "{s}"
        );
        assert!(s.contains("--setenv PATH /usr/bin"));
        assert!(s.contains("--setenv LC_ALL C"));
        assert!(!s.contains("RUNWAY"));
        assert!(s.contains("--tmpfs /home/u/repo/secrets --remount-ro /home/u/repo/secrets"));
        assert!(s.contains("--ro-bind-data 7 /home/u/.config/archentic/secrets.env"));
        assert!(s.contains("--json-status-fd 9"));
        assert!(
            s.ends_with("--chdir /home/u -- /usr/bin/zsh -f -c rg x"),
            "{s}"
        );
        assert_eq!(a.last().unwrap(), "rg x");
        assert_eq!(shell_argv(Some("/bin/bash")), vec!["/bin/bash", "-c"]);
        assert_eq!(shell_argv(None), vec!["/bin/bash", "-c"]);
        assert_eq!(shell_argv(Some("zsh")), vec!["/bin/bash", "-c"]);
        // the prelude runs in the same shell, before the command
        let sb = Sandbox {
            prelude: shell_prelude("/home/u/.local/bin/claude"),
            ..sb
        };
        let a = bwrap_argv(&masks, &[7], &sb, "rg x");
        let last = a.last().unwrap();
        assert!(last.starts_with("grep() {\n"), "{last}");
        assert!(last.ends_with("}\nrg x"), "{last}");
        assert!(last.contains("exec -a ugrep '/home/u/.local/bin/claude' -G --ignore-files"));
    }

    #[test]
    fn masks_take_configured_and_canonical_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let real = root.join("real-secrets");
        std::fs::create_dir(&real).unwrap();
        let link = root.join("secrets");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let file = root.join("secrets.env");
        std::fs::write(&file, "K=v\n").unwrap();
        let env = Env {
            home: root.to_string_lossy().into_owned(),
            secret_dirs: vec![
                link.to_string_lossy().into_owned(),
                root.join("missing").to_string_lossy().into_owned(),
            ],
            secret_files: vec![file.to_string_lossy().into_owned()],
            ..Env::default()
        };
        let m = masks(&env);
        assert_eq!(
            m,
            vec![
                Mask::Dir(link.to_string_lossy().into_owned()),
                Mask::Dir(real.to_string_lossy().into_owned()),
                Mask::File(file.to_string_lossy().into_owned()),
            ]
        );
        let home = root.to_string_lossy().into_owned();
        let cwd = root.join("elsewhere");
        std::fs::create_dir(&cwd).unwrap();
        let cwd = cwd.to_string_lossy().into_owned();
        assert!(trailer_needed(&m, &home, &home, "rg x"));
        assert!(!trailer_needed(&m, &cwd, &home, "rg x"));
        assert!(trailer_needed(&m, &cwd, &home, "rg x ~"));
        assert!(trailer_needed(
            &m,
            &cwd,
            &home,
            &format!("cd {home} && rg x")
        ));
        assert!(trailer_needed(&m, &cwd, &home, "ls ~/*"));
        assert!(trailer_needed(&m, &cwd, &home, "rg x $SOMEWHERE"));
        assert!(!trailer_needed(&m, &cwd, &home, "rg x ."));
        assert!(!trailer_needed(&m, &cwd, &home, "rg -g '*.md' x"));
    }
}
