//! archentic core v0: holds the one conversation, routes events between surfaces and the thinker,
//! decides permissions (guardian), keeps the action log and serves its own MCP tools.
//!
//! The binary `archentic-core` is a thin wrapper around [`Server`]; tests start the same server on
//! an ephemeral port.

pub mod brain;
pub mod brain_export;
pub mod clock;
pub mod config;
pub mod dream;
pub mod guardian;
pub mod hub;
pub mod lanes;
pub mod limits;
pub mod mcp;
pub mod memory;
pub mod modules;
pub mod notices;
pub mod ownfiles;
pub mod persona;
pub mod requests;
pub mod risk;
pub mod session;
pub mod settings;
pub mod snapshot;
pub mod speech;
pub mod stage;
pub mod store;
pub mod transport;
pub mod working;

use std::{future::Future, net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::{Context, Result};
use axum::{Router, routing::get};
use tokio::net::{TcpListener, UnixListener};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

pub use config::Config;

/// How often the core looks whether `lanes.toml` or a persona file changed (Markdown export).
const BRAIN_EXPORT_POLL: Duration = Duration::from_secs(10);

/// The directories no background or dream run may change anything in: this core's settings,
/// data and brain, Claude Code's settings, the program folders in home (a script put there under
/// a name that `commands` lists would run instead of the real program) and, always, the
/// production instance's settings and data folders. A test instance (Stufe 0) has folders of its
/// own; without the last ones a run of it could still write the person's real memory, requests
/// or `lanes.toml`.
pub fn lane_protected_dirs(
    config: &Config,
    brain_root: &std::path::Path,
    home: &str,
    path_var: &std::ffi::OsStr,
) -> Vec<PathBuf> {
    let h = std::path::Path::new(home);
    let mut dirs: Vec<PathBuf> = vec![
        config.config_dir.clone(),
        config.data_dir.clone(),
        brain_root.to_path_buf(),
        config::live_config_dir(),
        config::default_data_dir(),
        h.join(".claude"),
        h.join(".local/bin"),
        h.join("bin"),
        h.join(".cargo/bin"),
    ];
    dirs.extend(std::env::split_paths(path_var).filter(|p| p.starts_with(h) && p != h));
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| seen.insert(d.clone()));
    dirs
}

/// A bound but not yet running core.
pub struct Server {
    config: Config,
    tcp: TcpListener,
    unix: UnixListener,
}

impl Server {
    /// Bind the TCP address and the Unix socket.
    pub async fn bind(config: Config) -> Result<Self> {
        let tcp = TcpListener::bind(config.addr)
            .await
            .with_context(|| format!("bind {}", config.addr))?;
        let unix = transport::bind_unix(&config.socket)
            .with_context(|| format!("bind {}", config.socket.display()))?;
        Ok(Self { config, tcp, unix })
    }

    /// The actual TCP address (useful with port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.tcp
            .local_addr()
            .expect("bound listener has an address")
    }

    pub fn socket_path(&self) -> PathBuf {
        self.config.socket.clone()
    }

    /// Run until `shutdown` completes, then close everything and remove the socket file.
    pub async fn serve(self, shutdown: impl Future<Output = ()> + Send + 'static) -> Result<()> {
        let Self { config, tcp, unix } = self;
        let store = store::Store::open(&config.data_dir)?;
        // step 7b: where memory, requests, dreams, handovers and personas live
        let brain = brain::Brain::of(&config);
        let exporter = std::sync::Arc::new(brain_export::Exporter::new(
            brain.clone(),
            config.agenda.clone(),
        ));
        let (handle, rx) = hub::channel();
        // step 7b: a Syncthing conflict copy in the brain folder is a limit the person sees
        {
            let handle = handle.clone();
            brain::set_conflict_hook(move |path| {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                handle.record_limit(limits::LimitHit::new(
                    limits::BRAIN_CONFLICT,
                    name.clone(),
                    protocol::Lane::Main,
                    format!(
                        "Im gemeinsamen Ordner liegt eine Konflikt-Kopie ({name}); ich lese sie \
                         nicht. Bitte von Hand zusammenführen."
                    ),
                ));
            });
        }
        let hub = hub::Hub::new(
            store.clone(),
            config.timezone.clone(),
            config.cancel_grace,
            handle.clone(),
        )?
        .with_speak_text_turns(config.speak_text_turns)
        .with_agenda_config(config.agenda.clone())
        // step 7b: what background and dream runs may use (lanes.toml), and the core's own
        // addresses they may never talk to
        .with_lanes(&config.config_dir, {
            // nothing of Archy's own settings and files, nor Claude Code's, is changed by
            // a run nobody watches (step 7b review)
            let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
            let dirs = lane_protected_dirs(
                &config,
                brain.root(),
                &home,
                &std::env::var_os("PATH").unwrap_or_default(),
            );
            let dirs: Vec<&std::path::Path> = dirs.iter().map(|d| d.as_path()).collect();
            lanes::Floor::of(tcp.local_addr()?.port(), &config.socket).protect(&home, &dirs)
        })
        .with_session_fresh_tokens(config.session_fresh_tokens)
        .with_brain(&brain, exporter.clone())
        .with_snapshotter(if config.snapshots {
            let snapper = snapshot::Snapper::with_retention(config.snapshot_retention);
            // two pots: take older snapshots out of snapper's cleanup, prune Archy's own
            snapshot::spawn_startup_maintenance(
                config.snapshot_retention,
                snapper.prune_gate.clone(),
            );
            std::sync::Arc::new(snapper)
        } else {
            warn!("snapshots are turned off (core.toml): changes run without a safety net");
            std::sync::Arc::new(snapshot::NoSnapshots)
        });
        info!(
            addr = %tcp.local_addr()?,
            socket = %config.socket.display(),
            data_dir = %config.data_dir.display(),
            timezone = config.timezone,
            brain = %brain.root().display(),
            conversation_id = hub.conversation_id(),
            version = hub::CORE_VERSION,
            "core starting"
        );
        // step 7: memory and personas, shared by the hub (context, status) and the MCP tools
        let memory = std::sync::Arc::new(memory::Memory::new(brain.root(), &config.timezone));
        let personas = std::sync::Arc::new({
            let exporter = exporter.clone();
            persona::Personas::new(&config.config_dir)
                .with_dir(brain.personas_dir())
                .with_on_change(move || exporter.export_logged("persona changed"))
        });
        let hub = hub.with_personal(memory.clone(), personas.clone());
        let stage_files = hub.stage_files();
        let hub_task = tokio::spawn(hub.run(rx));

        let token = CancellationToken::new();
        let state = transport::AppState {
            hub: handle.clone(),
            shutdown: token.clone(),
            allowed_origins: std::sync::Arc::new(config.allowed_origins.clone()),
        };
        let modules = modules::Modules::new(handle.clone());
        if let Some(dir) = config.modules_dir.clone() {
            tokio::spawn(modules::run(
                modules.clone(),
                dir,
                config.modules_poll,
                token.child_token(),
            ));
        }
        let mcp = mcp::service(
            handle.clone(),
            store,
            config.timezone.clone(),
            modules,
            config.config_dir.clone(),
            memory,
            personas,
            token.child_token(),
        );
        // the stage (step 6): its page, its files, and a look at its documents every 500 ms
        let thumbs_dir = config.cache_dir.join("thumbs");
        {
            let dir = thumbs_dir.clone();
            tokio::task::spawn_blocking(move || {
                let n = stage::prune_thumbs(&dir, stage::THUMB_MAX_AGE);
                if n > 0 {
                    info!(removed = n, "old thumbnails removed");
                }
            });
        }
        if let Some(dir) = &config.web_dir {
            info!(dir = %dir.display(), "stage page served from disk");
        }
        let stage_web = stage::router(stage::WebState {
            files: stage_files,
            web_dir: config.web_dir.clone(),
            thumbs_dir,
            no_thumb_cache: std::sync::Arc::new(stage::no_thumb_cache_dirs(&config.cache_dir)),
            allowed_origins: std::sync::Arc::new(config.allowed_origins.clone()),
        });
        {
            let handle = handle.clone();
            let token = token.child_token();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(stage::DOCUMENT_POLL);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        _ = tick.tick() => handle.send(hub::HubMsg::StageTick),
                        _ = token.cancelled() => break,
                    }
                }
            });
        }
        // step 7b: the Markdown export at start, then whenever lanes.toml or a persona file
        // changes by hand (the tools and the dream export by themselves)
        {
            let exporter = exporter.clone();
            let token = token.child_token();
            tokio::spawn(async move {
                let ex = exporter.clone();
                let _ = tokio::task::spawn_blocking(move || ex.export_logged("core start")).await;
                let mut tick = tokio::time::interval(BRAIN_EXPORT_POLL);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                tick.tick().await;
                loop {
                    tokio::select! {
                        _ = tick.tick() => {
                            let ex = exporter.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                if let Some(Err(e)) = ex.export_if_inputs_changed() {
                                    warn!("brain export failed: {e}");
                                }
                            })
                            .await;
                        }
                        _ = token.cancelled() => break,
                    }
                }
            });
        }
        // step 7: due requests and notices, every second
        {
            let handle = handle.clone();
            let token = token.child_token();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        _ = tick.tick() => handle.send(hub::HubMsg::AgendaTick),
                        _ = token.cancelled() => break,
                    }
                }
            });
        }
        let app = Router::new()
            .route(protocol::EVENTS_PATH, get(transport::ws_handler))
            .nest_service(protocol::MCP_PATH, mcp)
            .nest_service("/stage", stage_web)
            .with_state(state);

        let unix_task = tokio::spawn(transport::serve_unix(unix, handle, token.clone()));
        let t = token.clone();
        tokio::spawn(async move {
            shutdown.await;
            info!("shutting down");
            t.cancel();
        });

        let http = axum::serve(tcp, app).with_graceful_shutdown(token.clone().cancelled_owned());
        let result = tokio::select! {
            r = http => r.map_err(anyhow::Error::from),
            _ = async { token.cancelled().await; tokio::time::sleep(Duration::from_secs(3)).await } => {
                warn!("connections did not close in time");
                Ok(())
            }
        };
        unix_task.abort();
        hub_task.abort();
        if let Err(e) = std::fs::remove_file(&config.socket)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            warn!("cannot remove socket: {e}");
        }
        info!("core stopped");
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stufe 0 review: a test instance's background run may not write the production
    /// instance's memory, requests or settings either.
    #[test]
    fn lane_floor_of_a_test_instance_protects_the_production_folders() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
        let mut config = Config::defaults();
        config.data_dir = PathBuf::from(&home).join(".local/share/archentic-test");
        config.config_dir = PathBuf::from(&home).join(".config/archentic-test");
        let dirs = lane_protected_dirs(
            &config,
            &config.data_dir.join("brain"),
            &home,
            std::ffi::OsStr::new(""),
        );
        let live_data = config::default_data_dir();
        let live_config = config::live_config_dir();
        assert!(dirs.contains(&live_data), "{dirs:?}");
        assert!(dirs.contains(&live_config), "{dirs:?}");
        assert!(dirs.contains(&config.data_dir));
        let refs: Vec<&std::path::Path> = dirs.iter().map(|d| d.as_path()).collect();
        let floor = lanes::Floor::of(
            8990,
            std::path::Path::new("/run/x/archentic-test/core.sock"),
        )
        .protect(&home, &refs);
        for target in [
            live_data.join("memory/person.md"),
            live_data.join("requests/r1.md"),
            live_config.join("lanes.toml"),
            live_config.join("persona.toml"),
        ] {
            let input = serde_json::json!({"file_path": target.to_string_lossy(), "content": "x"});
            assert!(
                floor.protected_target("Write", &input).is_some(),
                "{} is not protected",
                target.display()
            );
        }
        // the production core lists its own folders once
        let prod = lane_protected_dirs(
            &Config::defaults(),
            &config::default_data_dir(),
            &home,
            std::ffi::OsStr::new(""),
        );
        assert_eq!(prod.iter().filter(|d| **d == live_data).count(), 1);
    }
}
