use std::collections::VecDeque;
use std::env;
use std::io::Write;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tracing::{debug, warn};

pub use super::hud_script::{
    build_hud_overlay_csharp, build_hud_overlay_script, encode_hud_script_utf16le,
};
pub use super::hud_types::{
    DEFAULT_HUD_DURATION_MS, DEFAULT_HUD_OPACITY, HudChime, HudCorner, HudDispatchOptions,
    HudToastKind, HudToastMessage, HudTone, HudWireCommand, default_hud_test_toast,
    encode_wire_json_line,
};

const MAX_QUEUED_HUD_MESSAGES: usize = 8;
const MAX_CONSECUTIVE_SPAWN_FAILURES: u32 = 3;
const SHUTDOWN_GRACE_MS: u64 = 250;

/// Check whether `powershell.exe` is discoverable on `PATH` without spawning a child process.
pub fn is_powershell_available() -> bool {
    is_program_on_path("powershell.exe")
}

fn is_program_on_path(program: &str) -> bool {
    if program.contains('/') || program.contains('\\') {
        return Path::new(program).is_file();
    }
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| dir.join(program).is_file())
}

pub type RecordedHudLog = Arc<Mutex<Vec<(HudToastMessage, HudDispatchOptions)>>>;

struct HudQueueState {
    queue: VecDeque<HudWireCommand>,
    shutdown: bool,
}

enum HudBackend {
    Process {
        program: String,
        shared: Arc<(Mutex<HudQueueState>, Condvar)>,
        worker: Mutex<Option<JoinHandle<()>>>,
        unavailable: Arc<AtomicBool>,
    },
    Recording {
        records: RecordedHudLog,
    },
}

/// Non-blocking, lazily spawned persistent PowerShell WinForms HUD overlay and audio cue bridge.
pub struct HudOverlayBridge {
    backend: HudBackend,
}

impl Default for HudOverlayBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl HudOverlayBridge {
    pub fn new() -> Self {
        Self::with_program("powershell.exe")
    }

    pub fn with_program(program: impl Into<String>) -> Self {
        Self {
            backend: HudBackend::Process {
                program: program.into(),
                shared: Arc::new((
                    Mutex::new(HudQueueState {
                        queue: VecDeque::new(),
                        shutdown: false,
                    }),
                    Condvar::new(),
                )),
                worker: Mutex::new(None),
                unavailable: Arc::new(AtomicBool::new(false)),
            },
        }
    }

    /// Create an in-memory recording bridge that captures dispatched toasts without spawning PowerShell.
    pub fn new_recording() -> (Self, RecordedHudLog) {
        let records = Arc::new(Mutex::new(Vec::new()));
        let bridge = Self {
            backend: HudBackend::Recording {
                records: Arc::clone(&records),
            },
        };
        (bridge, records)
    }

    /// Return whether the configured HUD backend can accept dispatches.
    pub fn is_backend_available(&self) -> bool {
        match &self.backend {
            HudBackend::Process {
                program,
                unavailable,
                ..
            } => !unavailable.load(Ordering::Relaxed) && is_program_on_path(program),
            HudBackend::Recording { .. } => true,
        }
    }

    /// Queue a HUD toast / audio cue for asynchronous delivery without blocking the caller.
    pub fn dispatch(&self, toast: HudToastMessage, opts: HudDispatchOptions) -> bool {
        if !opts.show_visual && !opts.play_audio {
            return false;
        }
        match &self.backend {
            HudBackend::Recording { records } => {
                if let Ok(mut guard) = records.lock() {
                    guard.push((toast, opts));
                }
                true
            }
            HudBackend::Process {
                program,
                shared,
                worker,
                unavailable,
            } => {
                if unavailable.load(Ordering::Relaxed) {
                    return false;
                }
                if !is_program_on_path(program) {
                    unavailable.store(true, Ordering::Relaxed);
                    debug!(target: "poe2lab::hud", program = %program, "HUD backend binary not on PATH; using graceful no-op");
                    return false;
                }
                let cmd = HudWireCommand::show(toast, opts);
                {
                    let (lock, cvar) = &**shared;
                    let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
                    if guard.shutdown {
                        return false;
                    }
                    if guard.queue.len() >= MAX_QUEUED_HUD_MESSAGES {
                        guard.queue.pop_front();
                    }
                    guard.queue.push_back(cmd);
                    cvar.notify_one();
                }
                self.ensure_worker_started(program, shared, worker, unavailable);
                true
            }
        }
    }

    fn ensure_worker_started(
        &self,
        program: &str,
        shared: &Arc<(Mutex<HudQueueState>, Condvar)>,
        worker: &Mutex<Option<JoinHandle<()>>>,
        unavailable: &Arc<AtomicBool>,
    ) {
        let mut guard = worker.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_some() {
            return;
        }
        let prog = program.to_string();
        let q = Arc::clone(shared);
        let unavail = Arc::clone(unavailable);
        if let Ok(handle) = thread::Builder::new()
            .name("poe2-hud-overlay".to_string())
            .spawn(move || run_hud_worker_loop(&prog, q, unavail))
        {
            *guard = Some(handle);
        }
    }

    /// Gracefully signal `QUIT` to the persistent helper process and join the worker thread.
    pub fn shutdown(&self) {
        let HudBackend::Process { shared, worker, .. } = &self.backend else {
            return;
        };
        {
            let (lock, cvar) = &**shared;
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            guard.shutdown = true;
            guard.queue.clear();
            cvar.notify_all();
        }
        let handle = worker.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

impl Drop for HudOverlayBridge {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct HudChildProcess {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl HudChildProcess {
    fn spawn(program: &str, encoded_script: &str) -> Result<Self> {
        let mut child = Command::new(program)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-NoLogo",
                "-EncodedCommand",
                encoded_script,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to spawn persistent HUD host via {program}"))?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("HUD host stdin was not piped");
        };
        Ok(Self {
            child,
            stdin: Some(stdin),
        })
    }

    fn send_line(&mut self, line: &str) -> Result<()> {
        let stdin = self.stdin.as_mut().context("HUD host stdin closed")?;
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        Ok(())
    }

    fn shutdown(mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"QUIT\n");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + Duration::from_millis(SHUTDOWN_GRACE_MS);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run_hud_worker_loop(
    program: &str,
    shared: Arc<(Mutex<HudQueueState>, Condvar)>,
    unavailable: Arc<AtomicBool>,
) {
    let encoded = encode_hud_script_utf16le(&build_hud_overlay_script());
    let mut child: Option<HudChildProcess> = None;
    let mut consecutive_failures: u32 = 0;

    loop {
        let cmd = {
            let (lock, cvar) = &*shared;
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            while guard.queue.is_empty() && !guard.shutdown {
                guard = cvar.wait(guard).unwrap_or_else(|p| p.into_inner());
            }
            if guard.shutdown {
                break;
            }
            guard.queue.pop_front()
        };

        let Some(cmd) = cmd else {
            continue;
        };
        let Ok(line) = encode_wire_json_line(&cmd) else {
            continue;
        };

        if child.is_none() {
            match HudChildProcess::spawn(program, &encoded) {
                Ok(proc) => {
                    consecutive_failures = 0;
                    child = Some(proc);
                }
                Err(err) => {
                    consecutive_failures += 1;
                    warn!(target: "poe2lab::hud", error = %err, attempts = consecutive_failures, "HUD overlay helper unavailable");
                    if consecutive_failures >= MAX_CONSECUTIVE_SPAWN_FAILURES {
                        unavailable.store(true, Ordering::Relaxed);
                        break;
                    }
                    continue;
                }
            }
        }

        if let Some(active) = child.as_mut()
            && let Err(err) = active.send_line(&line)
        {
            debug!(target: "poe2lab::hud", error = %err, "HUD overlay pipe write failed; resetting helper");
            if let Some(dead) = child.take() {
                dead.shutdown();
            }
            if let Ok(mut respawned) = HudChildProcess::spawn(program, &encoded)
                && respawned.send_line(&line).is_ok()
            {
                child = Some(respawned);
            }
        }
    }

    if let Some(active) = child {
        active.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_script_encodes_within_windows_cmdline_limit_and_contains_win32_flags() {
        let cs = build_hud_overlay_csharp();
        for needle in [
            "WS_EX_TOPMOST",
            "WS_EX_LAYERED",
            "WS_EX_TRANSPARENT",
            "WS_EX_NOACTIVATE",
            "SW_SHOWNOACTIVATE",
            "SoundPlayer",
            "DataContractJsonSerializer",
            "QUIT",
        ] {
            assert!(cs.contains(needle), "missing {needle} in embedded HUD C#");
        }
        let ps = build_hud_overlay_script();
        assert!(ps.contains("Add-Type"));
        assert!(ps.contains("GZipStream"));
        let encoded = encode_hud_script_utf16le(&ps);
        assert!(
            encoded.len() < 24_000,
            "encoded PowerShell command must stay well under Windows 32KB limit (got {})",
            encoded.len()
        );
    }

    #[test]
    fn hud_wire_json_escapes_unicode_and_roundtrips_schema() {
        let toast = HudToastMessage {
            kind: HudToastKind::LootEval,
            tone: HudTone::Good,
            title: "UPGRADE: Stormcaller Wand".to_string(),
            subtitle: Some("Weapon 1 · vs. Glyph Wand (live)".to_string()),
            metrics: vec!["DPS Δ +12.4% → EHP +3.1%".to_string()],
            warnings: vec!["Requires Level 61".to_string()],
            duration_ms: DEFAULT_HUD_DURATION_MS,
            chime: Some(HudChime::Upgrade),
        };
        let cmd = HudWireCommand::show(
            toast.clone(),
            HudDispatchOptions {
                show_visual: true,
                play_audio: true,
                corner: HudCorner::BottomLeft,
                opacity: 0.9,
            },
        );
        let line = encode_wire_json_line(&cmd).expect("encode wire line");
        assert!(line.is_ascii(), "wire line must be pure ASCII: {line}");
        assert!(!line.contains('\n'));
        let parsed: HudWireCommand = serde_json::from_str(&line).expect("decode wire line");
        assert_eq!(parsed.op, "show");
        assert_eq!(parsed.corner, HudCorner::BottomLeft);
        assert_eq!(parsed.toast.as_ref(), Some(&toast));
        assert_eq!(HudCorner::parse("top-left"), Some(HudCorner::TopLeft));
        assert_eq!(
            HudCorner::parse("bottom_right"),
            Some(HudCorner::BottomRight)
        );
        assert_eq!(HudCorner::parse("bogus"), None);
    }

    #[test]
    fn hud_bridge_gracefully_noops_when_binary_missing_and_records_in_memory() {
        let missing = HudOverlayBridge::with_program("nonexistent-poe2lab-powershell-exe");
        assert!(!missing.is_backend_available());
        assert!(!missing.dispatch(default_hud_test_toast(), HudDispatchOptions::default()));
        missing.shutdown();

        let (rec_bridge, log) = HudOverlayBridge::new_recording();
        assert!(rec_bridge.is_backend_available());
        assert!(!rec_bridge.dispatch(
            default_hud_test_toast(),
            HudDispatchOptions {
                show_visual: false,
                play_audio: false,
                ..Default::default()
            }
        ));
        assert!(rec_bridge.dispatch(default_hud_test_toast(), HudDispatchOptions::default()));
        assert_eq!(log.lock().unwrap().len(), 1);
    }
}
