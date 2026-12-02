//! archentic shell: the strip at the bottom of the screen (`archentic-shell`, step 4) plus the
//! step 3 trial programs `trial-overlay` (trial a) and `trial-webview` (trial b), see `TRIALS.md`.
//!
//! - [`display`]: what the strip shows, a pure state machine (unit-tested)
//! - [`config`]: `shell.toml` (`text_scale`) and the style sheet
//! - [`net`]: the connection to the core in its own thread
//! - [`stage`]: the big surface in the middle (step 6): when it shows, where it takes clicks
//! - [`figure`]: Agent Archy's pictures at the left of the strip (step 6)

pub mod config;
pub mod display;
pub mod figure;
pub mod net;
pub mod stage;

use std::ffi::CStr;
use std::time::Duration;

use gtk4::glib;
use gtk4::prelude::*;

/// Names of the shared objects loaded into this process, in load (= symbol lookup) order.
pub fn loaded_libraries() -> Vec<String> {
    unsafe extern "C" fn collect(
        info: *mut libc::dl_phdr_info,
        _size: libc::size_t,
        data: *mut libc::c_void,
    ) -> libc::c_int {
        // SAFETY: `data` is the `Vec<String>` passed below, `info` is valid for this call.
        unsafe {
            let out = &mut *(data as *mut Vec<String>);
            let name = (*info).dlpi_name;
            if !name.is_null() {
                let name = CStr::from_ptr(name).to_string_lossy().into_owned();
                if !name.is_empty() {
                    out.push(name);
                }
            }
        }
        0
    }
    let mut out: Vec<String> = Vec::new();
    // SAFETY: the callback only writes into `out`, which outlives the call.
    unsafe {
        libc::dl_iterate_phdr(
            Some(collect),
            &mut out as *mut Vec<String> as *mut libc::c_void,
        );
    }
    out
}

/// gtk4-layer-shell shims some libwayland-client entry points, so it has to come
/// before libwayland-client in the symbol lookup order. With the current crates this
/// holds by itself: `libgtk4-layer-shell.so.0` is a direct DT_NEEDED entry of the
/// binary, while libwayland-client only arrives indirectly (through libgtk-4 and
/// libwebkitgtk-6.0). The dynamic loader builds the lookup scope breadth-first, so all
/// direct dependencies come before it (check: `readelf -d <bin> | grep NEEDED`, `ldd`).
/// A future dependency could break that silently (the window would then appear as a
/// normal toplevel), so this checks it at run time and exits loudly if it is wrong.
pub fn ensure_layer_shell_linked() {
    let libs = loaded_libraries();
    let pos = |needle: &str| libs.iter().position(|l| l.contains(needle));
    match (pos("libgtk4-layer-shell"), pos("libwayland-client")) {
        (Some(ls), Some(wl)) if ls < wl => {}
        (Some(_), None) => {}
        (ls, wl) => {
            eprintln!(
                "link order wrong: libgtk4-layer-shell at {ls:?}, libwayland-client at {wl:?}; \
                 run with LD_PRELOAD=/usr/lib/libgtk4-layer-shell.so as a stopgap"
            );
            std::process::exit(2);
        }
    }
}

/// `--seconds N` on the command line: quit after N seconds (for unattended test runs).
pub fn parse_seconds() -> Option<u32> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == "--seconds")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
}

/// Value of `--<name> <value>` on the command line.
pub fn arg_value(name: &str) -> Option<String> {
    let flag = format!("--{name}");
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| *a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// Quit the application after `seconds`.
pub fn quit_after(app: &gtk4::Application, seconds: u32) {
    let app = app.clone();
    glib::timeout_add_local_once(Duration::from_secs(seconds.into()), move || app.quit());
}

/// Resident set size of this process in KiB (from `/proc/self/status`).
pub fn rss_kib(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find(|l| l.starts_with("VmRSS:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
}
