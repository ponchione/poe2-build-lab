use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine as _;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClipboardFrame {
    Text(String),
    Empty,
    Unchanged,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClipboardPollEvent {
    Text(String),
    NoChange,
    Warning(String),
}

pub(crate) struct ClipboardPoller {
    watcher: Option<ClipboardWatcher>,
    use_persistent: bool,
    interval_ms: u64,
    interval: Duration,
}

impl ClipboardPoller {
    pub(crate) fn new(interval_ms: u64) -> Self {
        let clamped = interval_ms.max(50);
        let watcher = ClipboardWatcher::spawn(clamped).ok();
        let use_persistent = watcher.is_some();
        Self {
            watcher,
            use_persistent,
            interval_ms: clamped,
            interval: Duration::from_millis(clamped),
        }
    }

    pub(crate) fn next_event(&mut self) -> (ClipboardPollEvent, bool) {
        if self.watcher.is_none() && self.use_persistent {
            match ClipboardWatcher::spawn(self.interval_ms) {
                Ok(w) => self.watcher = Some(w),
                Err(_) => self.use_persistent = false,
            }
        }

        if let Some(active) = self.watcher.as_mut() {
            match active.next_frame() {
                Ok(ClipboardFrame::Text(raw)) => (ClipboardPollEvent::Text(raw), true),
                Ok(ClipboardFrame::Empty | ClipboardFrame::Unchanged) => {
                    (ClipboardPollEvent::NoChange, true)
                }
                Ok(ClipboardFrame::Error(msg)) => (ClipboardPollEvent::Warning(msg), true),
                Err(err) => {
                    self.watcher = None;
                    (ClipboardPollEvent::Warning(format!("{err:#}")), false)
                }
            }
        } else {
            match read_windows_clipboard_raw() {
                Ok(raw) => (ClipboardPollEvent::Text(raw), false),
                Err(err) => (ClipboardPollEvent::Warning(format!("{err:#}")), false),
            }
        }
    }

    pub(crate) fn sleep_if_needed(&self, slept_by_watcher: bool) {
        if !slept_by_watcher {
            thread::sleep(self.interval);
        }
    }
}

/// Read raw text from the Windows clipboard via WSL2 `powershell.exe Get-Clipboard -Raw`.
/// Returns an empty string if the clipboard has no text.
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
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        bail!(
            "powershell.exe Get-Clipboard exited with {}: {}",
            output.status,
            if stderr.is_empty() {
                "unknown error"
            } else {
                stderr.as_str()
            }
        );
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub(crate) fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// Detect whether `text` looks like a PoE 2 in-game Ctrl+C item or a PoB2 item block.
pub fn is_poe2_item_clipboard(text: &str) -> bool {
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = stripped
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !l.is_empty());

    let Some(first) = lines.next() else {
        return false;
    };
    let Some(second) = lines.next() else {
        return false;
    };
    if first.starts_with('<') || first.starts_with('{') || first.starts_with('[') {
        return false;
    }

    if starts_with_ascii_ci(first, "item class:") {
        return starts_with_ascii_ci(second, "rarity:")
            || lines
                .next()
                .is_some_and(|third| starts_with_ascii_ci(third, "rarity:"));
    }
    starts_with_ascii_ci(first, "rarity:") && !starts_with_ascii_ci(second, "rarity:")
}

pub(crate) fn build_watcher_script(interval_ms: u64) -> String {
    let clamped = interval_ms.max(50);
    format!(
        "$ErrorActionPreference = 'Stop'; \
Add-Type -MemberDefinition '[DllImport(\"user32.dll\")] public static extern uint GetClipboardSequenceNumber();' -Name 'ClipSeq' -Namespace 'Poe2Lab' | Out-Null; \
$lastSeq = $null; \
while ($true) {{ \
try {{ \
$seq = [Poe2Lab.ClipSeq]::GetClipboardSequenceNumber(); \
if ($null -eq $lastSeq -or $seq -eq 0 -or $seq -ne $lastSeq) {{ \
$text = Get-Clipboard -Raw; \
$lastSeq = $seq; \
if ([string]::IsNullOrEmpty($text)) {{ [Console]::Out.WriteLine('EMPTY') }} \
else {{ $b64 = [Convert]::ToBase64String([System.Text.Encoding]::UTF8.GetBytes($text)); [Console]::Out.WriteLine(\"CLIP:$b64\") }} \
}} else {{ [Console]::Out.WriteLine('UNCHANGED') }} \
}} catch {{ \
$errB64 = [Convert]::ToBase64String([System.Text.Encoding]::UTF8.GetBytes($_.Exception.Message)); \
[Console]::Out.WriteLine(\"ERR:$errB64\") \
}} \
[Console]::Out.Flush(); \
Start-Sleep -Milliseconds {clamped} \
}}\n"
    )
}

pub(crate) fn decode_clipboard_frame(line: &str) -> Result<ClipboardFrame> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let trimmed = trimmed.strip_prefix('\u{feff}').unwrap_or(trimmed);
    if trimmed == "UNCHANGED" {
        return Ok(ClipboardFrame::Unchanged);
    }
    if trimmed == "EMPTY" {
        return Ok(ClipboardFrame::Empty);
    }
    if let Some(b64) = trimmed.strip_prefix("CLIP:") {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .context("invalid base64 in CLIP clipboard frame")?;
        let text = String::from_utf8(bytes).context("invalid UTF-8 in CLIP clipboard frame")?;
        return Ok(ClipboardFrame::Text(text));
    }
    if let Some(b64) = trimmed.strip_prefix("ERR:") {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .context("invalid base64 in ERR clipboard frame")?;
        let msg = String::from_utf8_lossy(&bytes).into_owned();
        return Ok(ClipboardFrame::Error(msg));
    }
    bail!("unexpected clipboard watcher frame: {trimmed:?}")
}

pub(crate) struct ClipboardWatcher {
    child: Child,
    stdout: BufReader<ChildStdout>,
    stderr: Option<ChildStderr>,
    line_buf: String,
}

impl ClipboardWatcher {
    pub(crate) fn spawn(interval_ms: u64) -> Result<Self> {
        let mut child = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-NoLogo",
                "-Command",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context(
                "failed to spawn persistent powershell.exe clipboard watcher (use --from-dir <dir> when running offline)",
            )?;

        let script = build_watcher_script(interval_ms);
        let write_result = (|| -> Result<()> {
            let mut stdin = child
                .stdin
                .take()
                .context("clipboard watcher stdin was not piped")?;
            stdin
                .write_all(script.as_bytes())
                .context("failed to write watcher script to powershell.exe stdin")?;
            stdin
                .flush()
                .context("failed to flush powershell.exe stdin")?;
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }

        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            bail!("clipboard watcher stdout was not piped");
        };
        let stderr = child.stderr.take();

        Ok(Self {
            child,
            stdout: BufReader::new(stdout),
            stderr,
            line_buf: String::new(),
        })
    }

    pub(crate) fn next_frame(&mut self) -> Result<ClipboardFrame> {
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
            let detail = err_text.trim();
            bail!(
                "clipboard watcher exited unexpectedly ({}): {}",
                status.map_or_else(|| "unknown status".to_string(), |s| s.to_string()),
                if detail.is_empty() {
                    "EOF on stdout"
                } else {
                    detail
                }
            );
        }
        decode_clipboard_frame(&self.line_buf)
    }
}

impl Drop for ClipboardWatcher {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_clipboard_frame_handles_all_protocol_frames_and_errors() {
        let sample = "Item Class: Helmets\r\nRarity: Rare\r\nEclipse Visage — Grinning Mask\r\n";
        let encoded = base64::engine::general_purpose::STANDARD.encode(sample.as_bytes());
        assert_eq!(
            decode_clipboard_frame(&format!("CLIP:{encoded}\r\n")).expect("decode CLIP"),
            ClipboardFrame::Text(sample.to_string())
        );
        assert_eq!(
            decode_clipboard_frame("\u{feff}EMPTY\r\n").expect("decode EMPTY"),
            ClipboardFrame::Empty
        );
        assert_eq!(
            decode_clipboard_frame("UNCHANGED\n").expect("decode UNCHANGED"),
            ClipboardFrame::Unchanged
        );

        let err_b64 = base64::engine::general_purpose::STANDARD.encode("clipboard busy");
        assert_eq!(
            decode_clipboard_frame(&format!("ERR:{err_b64}\n")).expect("decode ERR"),
            ClipboardFrame::Error("clipboard busy".to_string())
        );

        assert!(decode_clipboard_frame("CLIP:not-valid-base64!!!").is_err());
        assert!(decode_clipboard_frame("BOGUS").is_err());
    }

    #[test]
    fn build_watcher_script_is_single_line_with_sequence_poll() {
        let script = build_watcher_script(25);
        assert!(script.ends_with('\n'));
        assert_eq!(script.matches('\n').count(), 1);
        assert!(script.contains("GetClipboardSequenceNumber"));
        assert!(script.contains("Start-Sleep -Milliseconds 50"));
    }

    #[test]
    fn is_poe2_item_clipboard_handles_variants_without_allocating_lines() {
        assert!(is_poe2_item_clipboard(
            "\u{feff}Item Class: Helmets\r\nRarity: Rare\r\nEclipse Visage\r\n"
        ));
        assert!(is_poe2_item_clipboard(
            "ITEM CLASS: Body Armours\rSome Extra Line\rRARITY: UNIQUE\rKaom's Heart"
        ));
        assert!(is_poe2_item_clipboard("Rarity: MAGIC\nSapphire Jewel"));
        assert!(!is_poe2_item_clipboard("Rarity: Rare\nRarity: Rare"));
        assert!(!is_poe2_item_clipboard("Item Class: Helmets"));
        assert!(!is_poe2_item_clipboard("<PathOfBuilding2>\nRarity: Rare"));
        assert!(!is_poe2_item_clipboard(
            "{\"Item Class\": \"Helmets\"}\nRarity: Rare"
        ));
        assert!(!is_poe2_item_clipboard("   \r\n\t  "));
    }
}
