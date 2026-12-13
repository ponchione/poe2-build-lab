use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use clap::Args;
use serde_json::json;
use tracing::{info, warn};

use crate::character::{
    get_active_character, list_characters, load_character, set_active_character,
};
use crate::config::WorkspacePaths;
use crate::ui::{
    AppState, CompanionRuntimeConfig, export_standalone_html, open_in_browser,
    probe_existing_ui_server, spawn_ui_server, start_companion_runtime, wait_for_shutdown_signal,
};

#[derive(Debug, Args)]
pub struct UiArgs {
    /// Loopback TCP port on 127.0.0.1 (pass 0 for an ephemeral OS port)
    #[arg(long, default_value_t = 3737)]
    pub port: u16,

    /// Character profile slug to focus in the UI (or embed first in --export-html)
    #[arg(long = "char")]
    pub char_slug: Option<String>,

    /// Open http://127.0.0.1:<port> in the default browser (WSL2 or Linux)
    #[arg(long)]
    pub open: bool,

    /// Start background foreground-gated clipboard watcher, Client.txt tailer, and startup upstream check
    #[arg(long)]
    pub companion: bool,

    /// Optional explicit path to Path of Exile 2's Client.txt log file
    #[arg(long = "client-txt")]
    pub client_txt: Option<PathBuf>,

    /// Automatically export and install .build into Windows BuildPlanner whenever a legal tree is saved
    #[arg(long = "auto-install-build")]
    pub auto_install_build: bool,

    /// Export a single self-contained offline HTML snapshot (file:// compatible) and exit
    #[arg(long = "export-html")]
    pub export_html: Option<PathBuf>,

    /// Timeout in seconds waiting for worker boot
    #[arg(long, default_value_t = 30)]
    pub boot_timeout_secs: u64,

    /// Timeout in seconds per worker RPC request
    #[arg(long, default_value_t = 30)]
    pub request_timeout_secs: u64,
}

pub fn run(paths: &WorkspacePaths, args: UiArgs, json_output: bool) -> Result<ExitCode> {
    let boot_timeout = Duration::from_secs(args.boot_timeout_secs.max(1));
    let request_timeout = Duration::from_secs(args.request_timeout_secs.max(1));

    if let Some(export_path) = args.export_html {
        let state = AppState::initialize(paths.clone(), boot_timeout, request_timeout)?;
        let report = export_standalone_html(&state, &export_path, args.char_slug.as_deref())?;
        shutdown_state(state);

        if json_output {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!(
                "Exported offline UI snapshot: {} ({} bytes, {} character(s), active={})",
                report.output_path,
                report.bytes,
                report.characters_embedded,
                report.active_slug.as_deref().unwrap_or("none")
            );
        }
        return Ok(ExitCode::SUCCESS);
    }

    if let Some(slug) = args
        .char_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        set_active_character(paths, slug)?;
    }

    if args.open && args.port != 0 && probe_existing_ui_server(args.port) {
        let url = format!("http://127.0.0.1:{}", args.port);
        if json_output {
            println!(
                "{}",
                serde_json::to_string(&json!({
                    "status": "already_running",
                    "url": url,
                    "port": args.port,
                }))?
            );
        } else {
            println!("poe2lab ui already running on {url}");
        }
        launch_browser(&url, json_output);
        return Ok(ExitCode::SUCCESS);
    }

    let state = Arc::new(AppState::initialize(
        paths.clone(),
        boot_timeout,
        request_timeout,
    )?);
    state
        .companion
        .set_auto_install_build(args.auto_install_build);
    let active_character = get_active_character(paths)?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let companion_enabled = args.companion;
    let client_txt_override = args.client_txt.clone();
    let auto_install_build = args.auto_install_build;

    let server_result: Result<()> = runtime.block_on(async {
        let handle = spawn_ui_server(Arc::clone(&state), args.port).await?;
        let url = handle.base_url();
        let bound_port = handle.addr.port();

        if companion_enabled {
            start_companion_runtime(
                Arc::clone(&state),
                CompanionRuntimeConfig {
                    client_txt: client_txt_override,
                    auto_install_build,
                    ..Default::default()
                },
            );
        }

        let log_file = state.log_store.log_file_string();
        info!(
            target: "poe2lab::ui",
            url = %url,
            port = bound_port,
            active_character = active_character.as_deref().unwrap_or(""),
            companion = companion_enabled,
            auto_install_build,
            log_file = log_file.as_deref().unwrap_or("disabled"),
            "UI server listening"
        );

        if json_output {
            println!(
                "{}",
                serde_json::to_string(&json!({
                    "status": "listening",
                    "url": url,
                    "port": bound_port,
                    "active_character": active_character,
                    "companion": companion_enabled,
                    "log_file": log_file,
                }))?
            );
        } else {
            println!("poe2lab ui listening on {url}");
            if let Some(active) = active_character.as_deref() {
                println!("active character: {active}");
            }
            if companion_enabled {
                println!("companion mode: active (foreground-gated clipboard + Client.txt)");
            }
            if let Some(path) = log_file.as_deref() {
                println!("log file:   {path}");
            }
            println!("Press Ctrl+C to stop.");
        }
        let _ = io::stdout().flush();

        let prewarm_paths = paths.clone();
        let prewarm_active = active_character.clone();
        let prewarm_res = state.resources();
        tokio::task::spawn_blocking(move || {
            let target = prewarm_active
                .and_then(|slug| load_character(&prewarm_paths, &slug).ok())
                .map(|prof| (prof.class, prof.ascendancy))
                .or_else(|| {
                    list_characters(&prewarm_paths, false)
                        .ok()
                        .and_then(|chars| chars.into_iter().next())
                        .map(|summary| (summary.class, summary.ascendancy))
                });
            if let Some((class_name, asc_opt)) = target {
                let _ = prewarm_res.geometry_cache.get_or_build_encoded(
                    &prewarm_res.graph,
                    &class_name,
                    asc_opt.as_deref(),
                );
            }
        });

        if args.open {
            launch_browser(&url, json_output);
        }

        tokio::select! {
            _ = wait_for_shutdown_signal() => {
                info!(target: "poe2lab::ui", reason = "signal", "UI server shutting down");
                state.companion.request_shutdown();
            }
            _ = state.companion.wait_for_shutdown() => {
                info!(target: "poe2lab::ui", reason = "api", "UI server shutting down");
            }
        }
        handle.shutdown().await?;
        Ok(())
    });

    runtime.shutdown_timeout(Duration::from_secs(2));
    shutdown_arc_state(state);
    server_result?;
    Ok(ExitCode::SUCCESS)
}

fn launch_browser(url: &str, json_output: bool) {
    match open_in_browser(url) {
        Ok(launcher) => {
            if !json_output {
                println!("opened browser via {launcher}");
            }
        }
        Err(err) => {
            warn!(target: "poe2lab::ui", error = %err, "could not launch browser automatically");
            eprintln!("warning: could not launch browser automatically: {err}");
        }
    }
}

fn shutdown_arc_state(state: Arc<AppState>) {
    state.companion.join_background_threads();
    if let Ok(owned) = Arc::try_unwrap(state) {
        shutdown_state(owned);
    }
}

fn shutdown_state(state: AppState) {
    if let Ok(sup_mutex) = Arc::try_unwrap(state.supervisor)
        && let Ok(sup) = sup_mutex.into_inner()
    {
        let _ = sup.shutdown();
    }
}
