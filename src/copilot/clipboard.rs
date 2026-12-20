use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;

use super::clipboard_filter::{
    ALLOWED_CLIPBOARD_PROCESSES, ClipboardPayload, classify_clipboard_payload,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardFrame {
    Text {
        source_app: Option<String>,
        text: String,
    },
    IgnoredApp(String),
    Empty,
    Unchanged,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardPollEvent {
    Text {
        source_app: Option<String>,
        text: String,
    },
    IgnoredApp(String),
    NoChange,
    Warning(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanionClipboardConfig {
    pub interval_ms: u64,
    pub foreground_gate: bool,
}

impl Default for CompanionClipboardConfig {
    fn default() -> Self {
        Self {
            interval_ms: 400,
            foreground_gate: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompanionClipboardEvent {
    Payload {
        source_app: Option<String>,
        payload: ClipboardPayload,
    },
    IgnoredApp(String),
    Warning(String),
}

pub struct ClipboardPoller {
    watcher: Option<ClipboardWatcher>,
    use_persistent: bool,
    foreground_gate: bool,
    interval_ms: u64,
    interval: Duration,
}

impl ClipboardPoller {
    pub fn new(interval_ms: u64) -> Self {
        Self::with_foreground_gate(interval_ms, true)
    }

    pub fn with_foreground_gate(interval_ms: u64, foreground_gate: bool) -> Self {
        let clamped = interval_ms.max(50);
        let watcher = ClipboardWatcher::spawn(clamped, foreground_gate).ok();
        let use_persistent = watcher.is_some();
        Self {
            watcher,
            use_persistent,
            foreground_gate,
            interval_ms: clamped,
            interval: Duration::from_millis(clamped),
        }
    }

    pub fn next_event(&mut self) -> (ClipboardPollEvent, bool) {
        if self.watcher.is_none() && self.use_persistent {
            match ClipboardWatcher::spawn(self.interval_ms, self.foreground_gate) {
                Ok(w) => self.watcher = Some(w),
                Err(_) => self.use_persistent = false,
            }
        }

        if let Some(active) = self.watcher.as_mut() {
            match active.next_frame() {
                Ok(ClipboardFrame::Text { source_app, text }) => {
                    (ClipboardPollEvent::Text { source_app, text }, false)
                }
                Ok(ClipboardFrame::IgnoredApp(app)) => (ClipboardPollEvent::IgnoredApp(app), false),
                Ok(ClipboardFrame::Empty | ClipboardFrame::Unchanged) => {
                    (ClipboardPollEvent::NoChange, false)
                }
                Ok(ClipboardFrame::Error(msg)) => (ClipboardPollEvent::Warning(msg), false),
                Err(err) => {
                    self.watcher = None;
                    (ClipboardPollEvent::Warning(format!("{err:#}")), false)
                }
            }
        } else if self.foreground_gate {
            (
                ClipboardPollEvent::Warning(
                    "foreground-gated clipboard watcher is unavailable; refusing ungated clipboard read"
                        .to_string(),
                ),
                false,
            )
        } else {
            match read_windows_clipboard_raw() {
                Ok(text) => (
                    ClipboardPollEvent::Text {
                        source_app: None,
                        text,
                    },
                    false,
                ),
                Err(err) => (ClipboardPollEvent::Warning(format!("{err:#}")), false),
            }
        }
    }

    pub fn sleep_if_needed(&self, slept_by_watcher: bool) {
        if !slept_by_watcher {
            thread::sleep(self.interval);
        }
    }
}

/// Drive a foreground-gated companion clipboard loop with cooperative pause and stop signals.
pub fn run_companion_clipboard_loop<F>(
    config: &CompanionClipboardConfig,
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    mut on_event: F,
) where
    F: FnMut(CompanionClipboardEvent),
{
    let mut poller: Option<ClipboardPoller> = None;
    let mut last_seen: Option<String> = None;
    let idle_sleep = Duration::from_millis(config.interval_ms.clamp(50, 200));

    while !stop.load(Ordering::Relaxed) {
        if paused.load(Ordering::Relaxed) {
            thread::sleep(idle_sleep);
            continue;
        }

        let active = poller.get_or_insert_with(|| {
            ClipboardPoller::with_foreground_gate(config.interval_ms, config.foreground_gate)
        });
        let (event, slept_by_watcher) = active.next_event();
        if stop.load(Ordering::Relaxed) {
            break;
        }

        match event {
            ClipboardPollEvent::Text { source_app, text } => {
                if last_seen.as_deref() != Some(text.as_str()) {
                    last_seen = Some(text.clone());
                    let payload = classify_clipboard_payload(source_app.as_deref(), &text);
                    if !matches!(payload, ClipboardPayload::Ignored) {
                        on_event(CompanionClipboardEvent::Payload {
                            source_app,
                            payload,
                        });
                    }
                }
            }
            ClipboardPollEvent::IgnoredApp(app) => {
                on_event(CompanionClipboardEvent::IgnoredApp(app));
            }
            ClipboardPollEvent::NoChange => {}
            ClipboardPollEvent::Warning(msg) => on_event(CompanionClipboardEvent::Warning(msg)),
        }

        if !slept_by_watcher && !stop.load(Ordering::Relaxed) {
            active.sleep_if_needed(false);
        }
    }
}

/// Read raw text from the Windows clipboard via WSL2 `powershell.exe Get-Clipboard -Raw`.
pub fn read_windows_clipboard_raw() -> Result<String> {
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Get-Clipboard -Raw",
        ])
        .output()
        .context(
            "failed to run powershell.exe to read Windows clipboard (use --from-dir <dir> when running offline)",
        )?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        bail!(
            "powershell.exe Get-Clipboard exited with {}: {}",
            output.status,
            if detail.is_empty() {
                "unknown error"
            } else {
                detail
            }
        );
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn build_watcher_script_inner(foreground_gate: bool, loop_head: &str, loop_tail: &str) -> String {
    let gate = if foreground_gate { "$true" } else { "$false" };
    let allow_list = ALLOWED_CLIPBOARD_PROCESSES
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "$ErrorActionPreference = 'Stop'; \
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
Add-Type -MemberDefinition '[DllImport(\"user32.dll\")] public static extern uint GetClipboardSequenceNumber(); [DllImport(\"user32.dll\")] public static extern IntPtr GetForegroundWindow(); [DllImport(\"user32.dll\")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);' -Name 'ClipGate' -Namespace 'Poe2Lab' | Out-Null; \
$allow = @({allow_list}); \
$gate = {gate}; \
$lastSeq = [Poe2Lab.ClipGate]::GetClipboardSequenceNumber(); \
{loop_head} \
try {{ \
$seq = [Poe2Lab.ClipGate]::GetClipboardSequenceNumber(); \
if ($seq -eq 0 -or $seq -ne $lastSeq) {{ \
$procName = ''; \
$hwnd = [Poe2Lab.ClipGate]::GetForegroundWindow(); \
if ($hwnd -ne [IntPtr]::Zero) {{ \
[uint32]$fgPid = 0; \
[void][Poe2Lab.ClipGate]::GetWindowThreadProcessId($hwnd, [ref]$fgPid); \
if ($fgPid -ne 0) {{ \
try {{ $procName = [System.Diagnostics.Process]::GetProcessById([int]$fgPid).ProcessName }} catch {{ $procName = '' }} \
}} \
}}; \
if ($gate -and ($allow -notcontains $procName)) {{ \
$lastSeq = $seq; \
$safeProc = $procName -replace '[\\r\\n]',''; \
[Console]::Out.WriteLine('IGNORED_APP:' + $safeProc) \
}} else {{ \
$text = Get-Clipboard -Raw; \
$lastSeq = $seq; \
if ([string]::IsNullOrEmpty($text)) {{ [Console]::Out.WriteLine('EMPTY') }} \
else {{ \
$appB64 = [Convert]::ToBase64String([System.Text.Encoding]::UTF8.GetBytes($procName)); \
$b64 = [Convert]::ToBase64String([System.Text.Encoding]::UTF8.GetBytes($text)); \
[Console]::Out.WriteLine('CLIP:' + $appB64 + ':' + $b64) \
}} \
}} \
}} else {{ [Console]::Out.WriteLine('UNCHANGED') }} \
}} catch {{ \
$errB64 = [Convert]::ToBase64String([System.Text.Encoding]::UTF8.GetBytes($_.Exception.Message)); \
[Console]::Out.WriteLine('ERR:' + $errB64) \
}} \
{loop_tail}"
    )
}

/// Build the single-line persistent PowerShell watcher script with optional Win32 foreground-window
/// allowlist gating so disallowed apps never trigger `Get-Clipboard`.
pub fn build_watcher_script(interval_ms: u64, foreground_gate: bool) -> String {
    let clamped = interval_ms.max(50);
    build_watcher_script_inner(
        foreground_gate,
        "while ($true) {",
        &format!("[Console]::Out.Flush(); Start-Sleep -Milliseconds {clamped} }}\n"),
    )
}

fn build_interactive_watcher_script(foreground_gate: bool) -> String {
    build_watcher_script_inner(
        foreground_gate,
        "while ($null -ne ($cmd = [Console]::In.ReadLine())) { if ($cmd -eq 'QUIT') { break };",
        "[Console]::Out.Flush() }",
    )
}

fn decode_b64_utf8(b64: &str, label: &str) -> Result<String> {
    let bytes = BASE64_STD
        .decode(b64)
        .with_context(|| format!("invalid base64 in {label}"))?;
    String::from_utf8(bytes).with_context(|| format!("invalid UTF-8 in {label}"))
}

/// Decode one stdout line emitted by the persistent clipboard watcher script.
pub fn decode_clipboard_frame(line: &str) -> Result<ClipboardFrame> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let trimmed = trimmed.strip_prefix('\u{feff}').unwrap_or(trimmed);
    if trimmed == "UNCHANGED" {
        return Ok(ClipboardFrame::Unchanged);
    }
    if trimmed == "EMPTY" {
        return Ok(ClipboardFrame::Empty);
    }
    if let Some(app) = trimmed.strip_prefix("IGNORED_APP:") {
        return Ok(ClipboardFrame::IgnoredApp(app.trim().to_string()));
    }
    if let Some(payload) = trimmed.strip_prefix("CLIP:") {
        if let Some((app_b64, text_b64)) = payload.split_once(':') {
            let app = decode_b64_utf8(app_b64, "CLIP process name")?;
            let text = decode_b64_utf8(text_b64, "CLIP clipboard text")?;
            return Ok(ClipboardFrame::Text {
                source_app: (!app.trim().is_empty()).then_some(app),
                text,
            });
        }
        return Ok(ClipboardFrame::Text {
            source_app: None,
            text: decode_b64_utf8(payload, "CLIP clipboard frame")?,
        });
    }
    if let Some(b64) = trimmed.strip_prefix("ERR:") {
        let bytes = BASE64_STD
            .decode(b64)
            .context("invalid base64 in ERR clipboard frame")?;
        return Ok(ClipboardFrame::Error(
            String::from_utf8_lossy(&bytes).into_owned(),
        ));
    }
    bail!("unexpected clipboard watcher frame: {trimmed:?}")
}

fn encode_powershell_utf16le(script: &str) -> String {
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    BASE64_STD.encode(bytes)
}

pub(crate) struct ClipboardWatcher {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr: Option<ChildStderr>,
    line_buf: String,
}

impl ClipboardWatcher {
    pub(crate) fn spawn(_interval_ms: u64, foreground_gate: bool) -> Result<Self> {
        let encoded = encode_powershell_utf16le(&build_interactive_watcher_script(foreground_gate));
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-NoLogo", "-EncodedCommand", &encoded])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("failed to spawn persistent powershell.exe clipboard watcher (use --from-dir <dir> when running offline)")?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            terminate_child(&mut child);
            bail!("clipboard watcher stdio was not piped");
        };
        let stderr = child.stderr.take();
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            stderr,
            line_buf: String::new(),
        })
    }

    pub(crate) fn next_frame(&mut self) -> Result<ClipboardFrame> {
        let stdin = self
            .stdin
            .as_mut()
            .context("clipboard watcher stdin closed")?;
        stdin
            .write_all(b"POLL\n")
            .and_then(|()| stdin.flush())
            .context("failed to send poll request to clipboard watcher")?;
        self.line_buf.clear();
        let bytes = self
            .stdout
            .read_line(&mut self.line_buf)
            .context("failed to read clipboard watcher stdout")?;
        if bytes == 0 {
            let status = self.child.wait().ok();
            let mut err_text = String::new();
            if let Some(mut stderr) = self.stderr.take() {
                let _ = stderr.read_to_string(&mut err_text);
            }
            let detail = match err_text.trim() {
                "" => "EOF on stdout",
                s => s,
            };
            let st = status.map_or_else(|| "unknown status".to_string(), |s| s.to_string());
            bail!("clipboard watcher exited unexpectedly ({st}): {detail}");
        }
        decode_clipboard_frame(&self.line_buf)
    }
}

fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

impl Drop for ClipboardWatcher {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"QUIT\n");
            let _ = stdin.flush();
        }
        terminate_child(&mut self.child);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_clipboard_frame_handles_protocol_frames_and_errors() {
        let err_b64 = BASE64_STD.encode("clipboard busy");
        assert_eq!(
            decode_clipboard_frame("\u{feff}EMPTY\r\n").expect("EMPTY"),
            ClipboardFrame::Empty
        );
        assert_eq!(
            decode_clipboard_frame("UNCHANGED\n").expect("UNCHANGED"),
            ClipboardFrame::Unchanged
        );
        assert_eq!(
            decode_clipboard_frame(&format!("ERR:{err_b64}\n")).expect("ERR"),
            ClipboardFrame::Error("clipboard busy".to_string())
        );
        assert!(decode_clipboard_frame("CLIP:not-valid-base64!!!").is_err());
        assert!(decode_clipboard_frame("BOGUS").is_err());
    }
}
