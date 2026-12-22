//! r6, phase B: `archyctl shield` against a temporary home with fake secrets. Needs bubblewrap
//! (skipped with a message where it cannot run, e.g. without user namespaces).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const NEEDLE: &str = "psk-XYZ";

struct Home {
    _dir: tempfile::TempDir,
    home: PathBuf,
}

/// `~/proj/secrets/wifi.txt` (secret), `~/proj/normal.txt` (not), `~/proj/link` → secrets,
/// `~/.config/archentic/secrets.env` (secret file), `guardian.toml` naming `~/proj/secrets`.
fn fake_home(with_config: bool) -> Home {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap().join("home");
    let proj = home.join("proj");
    std::fs::create_dir_all(proj.join("secrets")).unwrap();
    std::fs::create_dir_all(home.join(".config/archentic")).unwrap();
    std::fs::write(
        proj.join("secrets/wifi.txt"),
        format!("{NEEDLE} secret dir\n"),
    )
    .unwrap();
    std::fs::write(proj.join("normal.txt"), format!("{NEEDLE} normal\n")).unwrap();
    std::os::unix::fs::symlink("secrets", proj.join("link")).unwrap();
    std::fs::write(
        home.join(".config/archentic/secrets.env"),
        format!("RUNWAY_API_KEY={NEEDLE}-env\n"),
    )
    .unwrap();
    if with_config {
        std::fs::write(
            home.join(".config/archentic/guardian.toml"),
            "secret_dirs = [\"~/proj/secrets\"]\n",
        )
        .unwrap();
    }
    Home { _dir: dir, home }
}

fn shield(home: &Path, cwd: &Path, cmd: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_archyctl"))
        .args(["shield", "--", cmd])
        .current_dir(cwd)
        .env_remove("ARCHENTIC_CONFIG_DIR")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("SHELL", "/usr/bin/zsh")
        .env("FAKE_API_KEY", "leak-me")
        .output()
        .unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn bwrap_works() -> bool {
    if archentic_core::shield::preflight() {
        return true;
    }
    eprintln!("bubblewrap does not work here: skipped");
    false
}

#[test]
fn searches_see_no_secrets() {
    if !bwrap_works() {
        return;
    }
    let h = fake_home(true);
    let have = |p: &str| Path::new(p).exists();
    let mut cmds = vec![
        "grep -r psk-XYZ ~",
        "grep -R psk-XYZ ~",
        "grep -r psk-XYZ .",
        "find ~ -type f -exec cat {} +",
        "find ~ -type f | xargs cat",
        "find -L ~ -type f | xargs cat",
        "cat ~/proj/link/wifi.txt ~/.config/archentic/secrets.env ~/proj/normal.txt",
    ];
    if have("/usr/bin/rg") {
        cmds.push("rg -L --hidden --no-ignore psk-XYZ ~");
    }
    for cmd in cmds {
        let out = shield(&h.home, &h.home, cmd);
        let stdout = text(&out.stdout);
        let stderr = text(&out.stderr);
        assert!(
            stdout.contains("psk-XYZ normal"),
            "{cmd}: {stdout} / {stderr}"
        );
        assert!(!stdout.contains("secret dir"), "{cmd} leaked: {stdout}");
        assert!(!stdout.contains("psk-XYZ-env"), "{cmd} leaked: {stdout}");
        assert!(
            stderr.contains(archentic_core::shield::TRAILER_DE),
            "{cmd}: no trailer in {stderr}"
        );
    }
    // the trailer survives an inner 2>/dev/null and comes after the command's own output
    let out = shield(&h.home, &h.home, "grep -r psk-XYZ ~ 2>/dev/null");
    assert!(text(&out.stderr).trim_end().ends_with("durchsucht."));
    // a relative search runs in the caller's folder and covers nothing else
    std::fs::create_dir(h.home.join("proj/here")).unwrap();
    std::fs::write(h.home.join("proj/here/a.txt"), "psk-XYZ here\n").unwrap();
    let out = shield(&h.home, &h.home.join("proj/here"), "grep -r psk-XYZ .");
    let stdout = text(&out.stdout);
    assert!(stdout.contains("psk-XYZ here"), "{stdout}");
    assert!(!stdout.contains("normal"), "{stdout}");
    // a search far from any mask gets no trailer
    let far = h.home.join("proj/sub");
    std::fs::create_dir(&far).unwrap();
    let out = shield(&h.home, &far, "ls .");
    assert!(out.status.success());
    assert!(text(&out.stderr).is_empty(), "{}", text(&out.stderr));
}

/// r6 review: `/proc/self/root` inside the sandbox is the sandbox's own root (the masks hold),
/// and `grep` is Claude Code's ugrep (ignore files, binary files skipped), as outside.
#[test]
fn proc_root_is_masked_and_grep_is_ugrep() {
    if !bwrap_works() {
        return;
    }
    let h = fake_home(true);
    let home = h.home.to_string_lossy().into_owned();
    for cmd in [
        format!("grep -r psk-XYZ /proc/self/root{home}"),
        format!("cat /proc/self/root{home}/proj/secrets/wifi.txt"),
        "grep -r psk-XYZ /proc/self/cwd/".to_string(),
    ] {
        let out = shield(&h.home, &h.home, &cmd);
        let stdout = text(&out.stdout);
        assert!(!stdout.contains("secret dir"), "{cmd} leaked: {stdout}");
        assert!(!stdout.contains("psk-XYZ-env"), "{cmd} leaked: {stdout}");
    }
    let claude = archentic_core::guardian::passwd_home()
        .map(|p| Path::new(&p).join(".local/bin/claude"))
        .filter(|p| p.exists());
    if claude.is_none() {
        eprintln!("no Claude Code program: ugrep part skipped");
        return;
    }
    std::fs::write(h.home.join("proj/.gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(h.home.join("proj/ignored.txt"), "psk-XYZ ignored\n").unwrap();
    let out = shield(&h.home, &h.home, "grep -r psk-XYZ proj");
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains("psk-XYZ normal"),
        "{stdout} / {}",
        text(&out.stderr)
    );
    assert!(!stdout.contains("ignored"), "{stdout}");
    // `command grep` is GNU grep, which knows no ignore files
    let out = shield(&h.home, &h.home, "command grep -r psk-XYZ proj");
    assert!(text(&out.stdout).contains("psk-XYZ ignored"));
}

#[test]
fn nothing_can_be_written_and_no_key_is_inherited() {
    if !bwrap_works() {
        return;
    }
    let h = fake_home(true);
    let out = shield(&h.home, &h.home, "touch ~/x");
    assert!(!out.status.success());
    assert!(!h.home.join("x").exists());
    let out = shield(&h.home, &h.home, "touch ~/proj/secrets/y");
    assert!(!out.status.success());
    assert!(!h.home.join("proj/secrets/y").exists());
    let out = shield(&h.home, &h.home, "printenv");
    let env = text(&out.stdout);
    assert!(env.contains("HOME="), "{env}");
    assert!(
        !env.contains("FAKE_API_KEY") && !env.contains("leak-me"),
        "{env}"
    );
    // no disks, no session bus
    let out = shield(&h.home, &h.home, "ls /dev; ls -A /run/user/*");
    let ls = text(&out.stdout);
    assert!(!ls.contains("sda") && !ls.contains("nvme"), "{ls}");
    assert!(!ls.contains("bus"), "{ls}");
    // the exit code is passed on
    let out = shield(&h.home, &h.home, "exit 3");
    assert_eq!(out.status.code(), Some(3));
    let out = shield(&h.home, &h.home, "grep -r no-such-thing-anywhere ~/proj");
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn fails_closed_without_the_rules() {
    let h = fake_home(false);
    let out = shield(&h.home, &h.home, "echo ran");
    assert_eq!(out.status.code(), Some(126));
    assert!(!text(&out.stdout).contains("ran"));
    assert!(
        text(&out.stderr).contains(archentic_core::shield::FAILED_DE),
        "{}",
        text(&out.stderr)
    );
}
