use std::io::Write;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use flate2::Compression;
use flate2::write::GzEncoder;

const HUD_CSHARP: &str = r#"using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Text;
using System.IO;
using System.Media;
using System.Runtime.InteropServices;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Text;
using System.Threading;
using System.Windows.Forms;

namespace Poe2Lab {
    [DataContract]
    public class HudToastPayload {
        [DataMember(Name = "kind")] public string Kind;
        [DataMember(Name = "tone")] public string Tone;
        [DataMember(Name = "title")] public string Title;
        [DataMember(Name = "subtitle")] public string Subtitle;
        [DataMember(Name = "metrics")] public string[] Metrics;
        [DataMember(Name = "warnings")] public string[] Warnings;
        [DataMember(Name = "duration_ms")] public int DurationMs;
        [DataMember(Name = "chime")] public string Chime;
    }

    [DataContract]
    public class HudWireCommand {
        [DataMember(Name = "op")] public string Op;
        [DataMember(Name = "show_visual")] public bool ShowVisual;
        [DataMember(Name = "play_audio")] public bool PlayAudio;
        [DataMember(Name = "corner")] public string Corner;
        [DataMember(Name = "opacity")] public double Opacity;
        [DataMember(Name = "toast")] public HudToastPayload Toast;
    }

    public static class HudNative {
        public const int WS_EX_TOPMOST = 0x00000008, WS_EX_TRANSPARENT = 0x00000020, WS_EX_TOOLWINDOW = 0x00000080, WS_EX_LAYERED = 0x00080000, WS_EX_NOACTIVATE = 0x08000000;
        public const int SW_HIDE = 0, SW_SHOWNOACTIVATE = 4, WM_MOUSEACTIVATE = 0x0021, MA_NOACTIVATE = 3, WM_NCHITTEST = 0x0084, HTTRANSPARENT = -1;
        public const uint SWP_NOACTIVATE = 0x0010, SWP_SHOWWINDOW = 0x0040;
        public static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);
        [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
        [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int x, int y, int cx, int cy, uint uFlags);
        [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    }

    public static class HudAudioCues {
        private static readonly object AudioLock = new object();
        private static readonly Dictionary<string, byte[]> WavCache = new Dictionary<string, byte[]>();
        private static SoundPlayer _activePlayer;
        private static MemoryStream _activeStream;

        public static void Play(string chimeName) {
            if (string.IsNullOrEmpty(chimeName)) return;
            byte[] wav = GetOrBuildWav(chimeName.Trim().ToLowerInvariant());
            if (wav == null) return;
            lock (AudioLock) {
                try { DisposeUnlocked(); _activeStream = new MemoryStream(wav, false); _activePlayer = new SoundPlayer(_activeStream); _activePlayer.Play(); } catch {}
            }
        }

        public static void DisposeActive() {
            lock (AudioLock) { try { DisposeUnlocked(); } catch {} }
        }

        private static void DisposeUnlocked() {
            if (_activePlayer != null) { _activePlayer.Stop(); _activePlayer.Dispose(); _activePlayer = null; }
            if (_activeStream != null) { _activeStream.Dispose(); _activeStream = null; }
        }

        private static byte[] GetOrBuildWav(string key) {
            lock (AudioLock) { byte[] cached; if (WavCache.TryGetValue(key, out cached)) return cached; }
            double[] freqs; int[] durations;
            if (key == "upgrade") { freqs = new double[] { 523.25, 659.25, 783.99 }; durations = new int[] { 70, 70, 120 }; }
            else if (key == "downgrade") { freqs = new double[] { 311.13, 233.08 }; durations = new int[] { 85, 130 }; }
            else if (key == "warning") { freqs = new double[] { 440.0, 349.23 }; durations = new int[] { 90, 130 }; }
            else if (key == "level_up") { freqs = new double[] { 587.33, 739.99, 880.0, 1174.66 }; durations = new int[] { 70, 70, 75, 160 }; }
            else if (key == "quest") { freqs = new double[] { 523.25, 783.99 }; durations = new int[] { 100, 150 }; }
            else return null;
            byte[] built = SynthesizeNotesWav(freqs, durations, 0.16);
            lock (AudioLock) { WavCache[key] = built; }
            return built;
        }

        private static byte[] SynthesizeNotesWav(double[] freqs, int[] durationsMs, double amplitude) {
            const int sampleRate = 22050;
            int totalSamples = 0;
            for (int i = 0; i < durationsMs.Length; i++) totalSamples += (sampleRate * durationsMs[i]) / 1000;
            int dataBytes = totalSamples * 2;
            using (MemoryStream ms = new MemoryStream(44 + dataBytes))
            using (BinaryWriter bw = new BinaryWriter(ms)) {
                bw.Write(Encoding.ASCII.GetBytes("RIFF")); bw.Write(36 + dataBytes);
                bw.Write(Encoding.ASCII.GetBytes("WAVEfmt ")); bw.Write(16);
                bw.Write((short)1); bw.Write((short)1); bw.Write(sampleRate); bw.Write(sampleRate * 2);
                bw.Write((short)2); bw.Write((short)16);
                bw.Write(Encoding.ASCII.GetBytes("data")); bw.Write(dataBytes);
                for (int n = 0; n < freqs.Length; n++) {
                    int noteSamples = (sampleRate * durationsMs[n]) / 1000;
                    double freq = freqs[n];
                    int fadeIn = Math.Max(1, Math.Min(noteSamples / 6, sampleRate / 120));
                    int fadeOut = Math.Max(1, Math.Min(noteSamples / 3, sampleRate / 40));
                    for (int s = 0; s < noteSamples; s++) {
                        double env = 1.0;
                        if (s < fadeIn) env = 0.5 * (1.0 - Math.Cos(Math.PI * s / fadeIn));
                        else if (s > noteSamples - fadeOut) env = 0.5 * (1.0 - Math.Cos(Math.PI * (noteSamples - s) / fadeOut));
                        double t = (double)s / sampleRate;
                        double wave = Math.Sin(2.0 * Math.PI * freq * t) + 0.22 * Math.Sin(4.0 * Math.PI * freq * t);
                        double sample = Math.Max(-1.0, Math.Min(1.0, wave * amplitude * env * 0.82));
                        bw.Write((short)(sample * 32767.0));
                    }
                }
                bw.Flush();
                return ms.ToArray();
            }
        }
    }

    public class HudOverlayForm : Form {
        private const int CardWidth = 372, MarginPx = 20, FadeWindowMs = 550;
        private readonly System.Windows.Forms.Timer _timer;
        private readonly Font _titleFont, _badgeFont, _subFont, _metricFont, _warnFont;
        private HudToastPayload _toast;
        private double _targetOpacity = 0.92;
        private DateTime _dismissAtUtc = DateTime.UtcNow;
        private int _totalDurationMs = 6000;

        public HudOverlayForm() {
            FormBorderStyle = FormBorderStyle.None; ShowInTaskbar = false; TopMost = true;
            StartPosition = FormStartPosition.Manual; DoubleBuffered = true;
            BackColor = Color.FromArgb(18, 20, 26); Opacity = 0.0;
            Location = new Point(-32000, -32000); Size = new Size(CardWidth, 96);
            SetStyle(ControlStyles.OptimizedDoubleBuffer | ControlStyles.AllPaintingInWmPaint | ControlStyles.UserPaint, true);
            _titleFont = new Font("Segoe UI", 10.5f, FontStyle.Bold);
            _badgeFont = new Font("Segoe UI", 7.5f, FontStyle.Bold);
            _subFont = new Font("Segoe UI", 8.5f, FontStyle.Regular);
            _metricFont = new Font("Consolas", 9.0f, FontStyle.Bold);
            _warnFont = new Font("Segoe UI", 8.5f, FontStyle.Regular);
            _timer = new System.Windows.Forms.Timer(); _timer.Interval = 30; _timer.Tick += OnFadeTick;
        }

        protected override bool ShowWithoutActivation { get { return true; } }

        protected override CreateParams CreateParams {
            get {
                CreateParams cp = base.CreateParams;
                cp.ExStyle |= HudNative.WS_EX_TOPMOST | HudNative.WS_EX_TOOLWINDOW | HudNative.WS_EX_LAYERED | HudNative.WS_EX_TRANSPARENT | HudNative.WS_EX_NOACTIVATE;
                return cp;
            }
        }

        protected override void WndProc(ref Message m) {
            if (m.Msg == HudNative.WM_MOUSEACTIVATE) { m.Result = new IntPtr(HudNative.MA_NOACTIVATE); return; }
            if (m.Msg == HudNative.WM_NCHITTEST) { m.Result = new IntPtr(HudNative.HTTRANSPARENT); return; }
            base.WndProc(ref m);
        }

        public void ShowToast(HudWireCommand cmd) {
            if (cmd == null || cmd.Toast == null) return;
            _toast = cmd.Toast;
            _targetOpacity = Math.Max(0.25, Math.Min(1.0, cmd.Opacity > 0.0 ? cmd.Opacity : 0.92));
            _totalDurationMs = Math.Max(1000, Math.Min(30000, _toast.DurationMs > 0 ? _toast.DurationMs : 6000));
            _dismissAtUtc = DateTime.UtcNow.AddMilliseconds(_totalDurationMs);

            Rectangle area = Screen.PrimaryScreen != null ? Screen.PrimaryScreen.WorkingArea : new Rectangle(0, 0, 1920, 1080);
            int width = Math.Min(CardWidth, Math.Max(260, area.Width - MarginPx * 2));
            int height = Math.Min(Math.Max(120, area.Height - MarginPx * 2), MeasureCardHeight(width));

            string corner = (cmd.Corner ?? "top_right").Trim().ToLowerInvariant();
            int x = (corner == "top_left" || corner == "bottom_left") ? area.Left + MarginPx : area.Right - width - MarginPx;
            int y = (corner == "bottom_right" || corner == "bottom_left") ? area.Bottom - height - MarginPx : area.Top + MarginPx;

            Size = new Size(width, height); Location = new Point(x, y); Opacity = _targetOpacity;
            HudNative.SetWindowPos(Handle, HudNative.HWND_TOPMOST, x, y, width, height, HudNative.SWP_NOACTIVATE | HudNative.SWP_SHOWWINDOW);
            HudNative.ShowWindow(Handle, HudNative.SW_SHOWNOACTIVATE);
            Invalidate(); _timer.Start();
        }

        private void OnFadeTick(object sender, EventArgs e) {
            double remainingMs = (_dismissAtUtc - DateTime.UtcNow).TotalMilliseconds;
            if (remainingMs <= 0.0) { _timer.Stop(); Opacity = 0.0; HudNative.ShowWindow(Handle, HudNative.SW_HIDE); return; }
            if (remainingMs < FadeWindowMs) Opacity = _targetOpacity * (remainingMs / FadeWindowMs);
            else if (Math.Abs(Opacity - _targetOpacity) > 0.01) Opacity = _targetOpacity;
            Invalidate();
        }

        private int MeasureCardHeight(int width) {
            if (_toast == null) return 96;
            int contentW = Math.Max(140, width - 30);
            int h = 14 + MeasureLineHeight(_toast.Title ?? "", _titleFont, Math.Max(100, contentW - 76)) + 4;
            if (!string.IsNullOrEmpty(_toast.Subtitle)) h += MeasureLineHeight(_toast.Subtitle, _subFont, contentW) + 6;
            if (_toast.Metrics != null && _toast.Metrics.Length > 0) {
                h += 6;
                for (int i = 0; i < _toast.Metrics.Length && i < 6; i++)
                    if (!string.IsNullOrEmpty(_toast.Metrics[i])) h += MeasureLineHeight(_toast.Metrics[i], _metricFont, contentW) + 3;
            }
            if (_toast.Warnings != null && _toast.Warnings.Length > 0) {
                h += 5;
                for (int i = 0; i < _toast.Warnings.Length && i < 4; i++)
                    if (!string.IsNullOrEmpty(_toast.Warnings[i])) h += MeasureLineHeight("! " + _toast.Warnings[i], _warnFont, contentW) + 3;
            }
            return Math.Max(74, h + 14);
        }

        private static int MeasureLineHeight(string text, Font font, int maxWidth) {
            Size measured = TextRenderer.MeasureText(text ?? "", font, new Size(maxWidth, 400), TextFormatFlags.WordBreak | TextFormatFlags.NoPadding);
            return Math.Max(font.Height, measured.Height);
        }

        private static Color ToneColor(string tone) {
            string t = (tone ?? "info").Trim().ToLowerInvariant();
            if (t == "good") return Color.FromArgb(74, 222, 128);
            if (t == "bad") return Color.FromArgb(248, 113, 113);
            if (t == "warn") return Color.FromArgb(251, 191, 36);
            return Color.FromArgb(200, 169, 110);
        }

        private static string KindBadgeText(string kind) {
            string k = (kind ?? "info").Trim().ToLowerInvariant();
            if (k == "loot_eval") return "LOOT";
            if (k == "level_up") return "LEVEL UP";
            if (k == "zone_quest") return "ZONE";
            if (k == "death") return "DEATH";
            if (k == "waystone") return "WAYSTONE";
            return "INFO";
        }

        private static Color MetricColor(string line) {
            if (string.IsNullOrEmpty(line)) return Color.FromArgb(226, 221, 210);
            bool hasPlus = line.IndexOf(" +", StringComparison.Ordinal) >= 0 || line.StartsWith("+");
            bool hasMinus = line.IndexOf(" -", StringComparison.Ordinal) >= 0 || line.StartsWith("-");
            if (hasPlus && !hasMinus) return Color.FromArgb(110, 231, 155);
            if (hasMinus && !hasPlus) return Color.FromArgb(252, 146, 146);
            return Color.FromArgb(226, 221, 210);
        }

        protected override void OnPaint(PaintEventArgs e) {
            Graphics g = e.Graphics;
            g.SmoothingMode = SmoothingMode.AntiAlias; g.TextRenderingHint = TextRenderingHint.ClearTypeGridFit;
            Color accent = ToneColor(_toast != null ? _toast.Tone : "info");
            using (SolidBrush bg = new SolidBrush(Color.FromArgb(18, 20, 26))) g.FillRectangle(bg, 0, 0, Width, Height);
            using (SolidBrush bar = new SolidBrush(accent)) g.FillRectangle(bar, 0, 0, 4, Height);
            using (Pen border = new Pen(Color.FromArgb(52, 56, 70), 1f)) g.DrawRectangle(border, 0, 0, Width - 1, Height - 1);
            if (_toast == null) return;

            int x = 14, y = 11, contentW = Math.Max(140, Width - 26);
            string badge = KindBadgeText(_toast.Kind);
            Size badgeSize = TextRenderer.MeasureText(badge, _badgeFont);
            int badgeW = badgeSize.Width + 8, badgeH = badgeSize.Height + 2;
            Rectangle badgeRect = new Rectangle(Width - badgeW - 12, y, badgeW, badgeH);
            using (SolidBrush badgeBg = new SolidBrush(Color.FromArgb(34, 38, 49)))
            using (Pen badgeBorder = new Pen(Color.FromArgb(110, accent), 1f)) {
                g.FillRectangle(badgeBg, badgeRect); g.DrawRectangle(badgeBorder, badgeRect);
            }
            TextRenderer.DrawText(g, badge, _badgeFont, badgeRect, accent, TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPadding);

            int titleW = Math.Max(100, contentW - badgeW - 10);
            int titleH = MeasureLineHeight(_toast.Title ?? "", _titleFont, titleW);
            TextRenderer.DrawText(g, _toast.Title ?? "", _titleFont, new Rectangle(x, y, titleW, titleH + 2), Color.FromArgb(243, 239, 230), TextFormatFlags.WordBreak | TextFormatFlags.NoPadding);
            y += Math.Max(titleH, badgeH) + 4;

            if (!string.IsNullOrEmpty(_toast.Subtitle)) {
                int subH = MeasureLineHeight(_toast.Subtitle, _subFont, contentW);
                TextRenderer.DrawText(g, _toast.Subtitle, _subFont, new Rectangle(x, y, contentW, subH + 2), Color.FromArgb(166, 160, 149), TextFormatFlags.WordBreak | TextFormatFlags.NoPadding);
                y += subH + 6;
            }
            if (_toast.Metrics != null && _toast.Metrics.Length > 0) {
                using (Pen sep = new Pen(Color.FromArgb(38, 42, 54), 1f)) g.DrawLine(sep, x, y, Width - 12, y);
                y += 5;
                for (int i = 0; i < _toast.Metrics.Length && i < 6; i++) {
                    string line = _toast.Metrics[i];
                    if (string.IsNullOrEmpty(line)) continue;
                    int lh = MeasureLineHeight(line, _metricFont, contentW);
                    TextRenderer.DrawText(g, line, _metricFont, new Rectangle(x, y, contentW, lh + 2), MetricColor(line), TextFormatFlags.WordBreak | TextFormatFlags.NoPadding);
                    y += lh + 3;
                }
            }
            if (_toast.Warnings != null && _toast.Warnings.Length > 0) {
                y += 3;
                for (int i = 0; i < _toast.Warnings.Length && i < 4; i++) {
                    string warn = _toast.Warnings[i];
                    if (string.IsNullOrEmpty(warn)) continue;
                    string text = "! " + warn;
                    int wh = MeasureLineHeight(text, _warnFont, contentW);
                    TextRenderer.DrawText(g, text, _warnFont, new Rectangle(x, y, contentW, wh + 2), Color.FromArgb(251, 191, 36), TextFormatFlags.WordBreak | TextFormatFlags.NoPadding);
                    y += wh + 3;
                }
            }
            double rem = (_dismissAtUtc - DateTime.UtcNow).TotalMilliseconds;
            double frac = _totalDurationMs > 0 ? Math.Max(0.0, Math.Min(1.0, rem / _totalDurationMs)) : 0.0;
            int barW = (int)Math.Round((Width - 4) * frac);
            if (barW > 0) using (SolidBrush prog = new SolidBrush(Color.FromArgb(160, accent))) g.FillRectangle(prog, 4, Height - 3, barW, 3);
        }

        protected override void Dispose(bool disposing) {
            if (disposing) { _timer.Stop(); _timer.Dispose(); _titleFont.Dispose(); _badgeFont.Dispose(); _subFont.Dispose(); _metricFont.Dispose(); _warnFont.Dispose(); }
            base.Dispose(disposing);
        }
    }

    public static class HudOverlayHost {
        private static readonly DataContractJsonSerializer Serializer = new DataContractJsonSerializer(typeof(HudWireCommand));

        public static void Run() {
            try { HudNative.SetProcessDPIAware(); } catch {}
            Application.EnableVisualStyles();
            HudOverlayForm form = new HudOverlayForm();
            IntPtr handle = form.Handle;
            HudNative.ShowWindow(handle, HudNative.SW_HIDE);

            Thread reader = new Thread(delegate() {
                try {
                    string line;
                    while ((line = Console.In.ReadLine()) != null) {
                        string trimmed = line.Trim();
                        if (trimmed.Length == 0) continue;
                        if (trimmed == "QUIT") break;
                        HudWireCommand cmd = ParseCommand(trimmed);
                        if (cmd == null) continue;
                        if (string.Equals(cmd.Op, "quit", StringComparison.OrdinalIgnoreCase)) break;
                        if (cmd.PlayAudio && cmd.Toast != null && !string.IsNullOrEmpty(cmd.Toast.Chime)) HudAudioCues.Play(cmd.Toast.Chime);
                        if (cmd.ShowVisual && cmd.Toast != null) {
                            HudWireCommand captured = cmd;
                            try { form.BeginInvoke((MethodInvoker)delegate { form.ShowToast(captured); }); } catch {}
                        }
                    }
                } catch {} finally {
                    HudAudioCues.DisposeActive();
                    try { form.BeginInvoke((MethodInvoker)delegate { form.Close(); Application.ExitThread(); }); } catch {}
                }
            });
            reader.IsBackground = true;
            reader.Start();
            Console.Out.WriteLine("READY"); Console.Out.Flush();
            Application.Run();
            form.Dispose();
        }

        private static HudWireCommand ParseCommand(string jsonLine) {
            try {
                using (MemoryStream ms = new MemoryStream(Encoding.UTF8.GetBytes(jsonLine))) return (HudWireCommand)Serializer.ReadObject(ms);
            } catch { return null; }
        }
    }
}"#;

/// Return the full embedded C# 5.0 source for the Win32 click-through WinForms HUD overlay.
pub fn build_hud_overlay_csharp() -> String {
    HUD_CSHARP.to_string()
}

/// Build the persistent PowerShell script that decompresses and compiles the embedded C# 5.0
/// WinForms click-through overlay and PCM WAV audio player, staying well under Windows' command
/// line length limit when UTF-16LE Base64 encoded.
pub fn build_hud_overlay_script() -> String {
    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    let _ = gz.write_all(HUD_CSHARP.as_bytes());
    let b64 = BASE64_STD.encode(gz.finish().unwrap_or_default());
    format!(
        "$ErrorActionPreference='Stop';\
[Console]::InputEncoding=[Text.Encoding]::UTF8;\
[Console]::OutputEncoding=[Text.Encoding]::UTF8;\
$b=[Convert]::FromBase64String('{b64}');\
$ms=New-Object IO.MemoryStream(,$b);\
$gz=New-Object IO.Compression.GZipStream($ms,[IO.Compression.CompressionMode]::Decompress);\
$sr=New-Object IO.StreamReader($gz,[Text.Encoding]::UTF8);\
$src=$sr.ReadToEnd();\
$sr.Dispose();$gz.Dispose();$ms.Dispose();\
Add-Type -TypeDefinition $src -ReferencedAssemblies @('System.Windows.Forms','System.Drawing','System.Runtime.Serialization','System.Xml');\
[Poe2Lab.HudOverlayHost]::Run()"
    )
}

/// Encode a PowerShell script as UTF-16LE Base64 for `powershell.exe -EncodedCommand`.
pub fn encode_hud_script_utf16le(script: &str) -> String {
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    BASE64_STD.encode(bytes)
}
