//! `archyctl shield -- '<command>'` (r6, phase B): run a search in the guardian's sandbox.
//!
//! The guardian rewrites a search over a folder that holds a secrets folder (`grep -r psk ~`)
//! to this command. It reads the masks itself (`guardian.toml`, `secrets.env`; nothing on the
//! command line changes them), runs the command under bubblewrap with the secrets folders and
//! files empty, the file system read-only, no disks, no network and a cleared environment
//! ([`archentic_core::shield`]), and passes the command's exit code on. After the command it
//! writes [`shield::TRAILER_DE`] to its own stderr when a mask lies in the searched area, so an
//! inner `2>/dev/null` cannot swallow it. If the sandbox cannot be set up, nothing runs: it
//! says so ([`shield::FAILED_DE`]) and exits with [`shield::FAILED_EXIT`].

use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::Command;

use archentic_core::guardian;
use archentic_core::shield::{self, Mask, Sandbox};

/// The command of `archyctl shield [--] <words…>`: the words joined by spaces (the guardian
/// writes exactly one quoted word).
pub fn command_of(args: &[String]) -> Option<String> {
    let rest = match args.first() {
        Some(a) if a == "--" => &args[1..],
        _ => args,
    };
    (!rest.is_empty()).then(|| rest.join(" "))
}

/// Run `cmd` shielded; the exit code to end with.
pub fn run(cmd: &str) -> u8 {
    match run_inner(cmd) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{}", shield::FAILED_DE);
            eprintln!("archyctl shield: {e}");
            shield::FAILED_EXIT
        }
    }
}

/// A pipe; `inherit_read`/`inherit_write`: that end stays open in the child (no close-on-exec).
fn pipe(inherit_read: bool, inherit_write: bool) -> Result<(OwnedFd, OwnedFd), String> {
    let mut fds = [0i32; 2];
    // SAFETY: `fds` is a valid array of two descriptors for pipe2 to fill.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(format!("pipe: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: pipe2 succeeded, both descriptors are open and owned by nobody else.
    let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    for (fd, inherit) in [(&r, inherit_read), (&w, inherit_write)] {
        // SAFETY: `fd` is an open descriptor we own.
        if inherit && unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, 0) } != 0 {
            return Err(format!("fcntl: {}", std::io::Error::last_os_error()));
        }
    }
    Ok((r, w))
}

/// The value of `"exit-code": N` in bubblewrap's JSON status.
fn exit_code_of(status: &str) -> Option<i32> {
    let rest = &status[status.find("\"exit-code\"")? + "\"exit-code\"".len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn run_inner(cmd: &str) -> Result<u8, String> {
    let env = guardian::Env::for_shield()?;
    let masks = shield::masks(&env);
    let cwd = std::env::current_dir()
        .map_err(|e| format!("no working directory: {e}"))?
        .to_string_lossy()
        .into_owned();
    // one empty pipe per masked file: bubblewrap reads it to its end, an empty file
    let mut file_fds: Vec<OwnedFd> = Vec::new();
    for m in &masks {
        if let Mask::File(_) = m {
            let (r, w) = pipe(true, false)?;
            drop(w);
            file_fds.push(r);
        }
    }
    let (status_r, status_w) = pipe(false, true)?;
    let sandbox = Sandbox {
        cwd: cwd.clone(),
        // SAFETY: getuid has no preconditions and cannot fail.
        uid: unsafe { libc::getuid() },
        shell: shield::shell_argv(std::env::var("SHELL").ok().as_deref()),
        env: shield::kept_env(std::env::vars()),
        status_fd: Some(status_w.as_raw_fd()),
        prelude: shield::shell_prelude(&format!(
            "{}/.local/bin/claude",
            guardian::passwd_home()
                .unwrap_or_else(|| env.home.clone())
                .trim_end_matches('/')
        )),
    };
    let raw: Vec<i32> = file_fds.iter().map(AsRawFd::as_raw_fd).collect();
    let argv = shield::bwrap_argv(&masks, &raw, &sandbox, cmd);
    let mut child = Command::new(shield::BWRAP)
        .args(&argv)
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", shield::BWRAP))?;
    drop(file_fds);
    drop(status_w);
    let status = child
        .wait()
        .map_err(|e| format!("waiting for {}: {e}", shield::BWRAP))?;
    let mut text = String::new();
    let _ = std::fs::File::from(status_r).read_to_string(&mut text);
    // bubblewrap reports the child's pid once the sandbox stands; without it nothing ran
    if !text.contains("child-pid") {
        return Err(format!(
            "{} could not set up the sandbox ({status})",
            shield::BWRAP
        ));
    }
    let code = exit_code_of(&text)
        .or_else(|| status.code())
        .or_else(|| {
            use std::os::unix::process::ExitStatusExt;
            status.signal().map(|s| 128 + s)
        })
        .unwrap_or(1);
    if shield::trailer_needed(&masks, &cwd, &env.home, cmd) {
        eprintln!("{}", shield::TRAILER_DE);
    }
    Ok(u8::try_from(code.clamp(0, 255)).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_and_exit_code() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(command_of(&s(&["--", "rg x ~"])).as_deref(), Some("rg x ~"));
        assert_eq!(command_of(&s(&["rg", "x"])).as_deref(), Some("rg x"));
        assert_eq!(command_of(&s(&["--"])), None);
        assert_eq!(command_of(&[]), None);
        assert_eq!(
            exit_code_of("{ \"child-pid\": 12 }\n{ \"exit-code\": 3 }\n"),
            Some(3)
        );
        assert_eq!(exit_code_of("{ \"child-pid\": 12 }"), None);
    }
}
