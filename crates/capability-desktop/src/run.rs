//! Running external programs (hyprctl, theme, gsettings, kill) with a time limit.

use std::{path::Path, process::Stdio, time::Duration};

use tokio::process::Command;

/// Runs `program args…`; on success returns stdout without trailing white space. The error text
/// names the program and carries its output, so it can go to the thinker as it is.
pub async fn run(program: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    run_env(program, args, &[], timeout).await
}

/// Like [`run`], with extra environment variables for the program.
pub async fn run_env(
    program: &Path,
    args: &[&str],
    envs: &[(&str, String)],
    timeout: Duration,
) -> Result<String, String> {
    let name = program.display().to_string();
    let child = Command::new(program)
        .args(args)
        .envs(envs.iter().map(|(k, v)| (*k, v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot start {name}: {e}"))?;
    let out = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(format!("{name} failed: {e}")),
        Err(_) => return Err(format!("{name} took longer than {} s", timeout.as_secs())),
    };
    let stdout = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let detail = [stdout.trim(), stderr.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        Err(format!(
            "{name} {} failed ({}): {detail}",
            args.first().unwrap_or(&""),
            out.status
        ))
    }
}
