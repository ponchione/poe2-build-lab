use std::io::Write;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use flate2::Compression;
use flate2::write::GzEncoder;

use super::hud_script_audio::HUD_CORE_CSHARP;

const HUD_FORM_CSHARP: &str = r#"    public class HudOverlayForm : Form {
        private const int CardWidth = 372;
        private const int MarginPx = 20;
        private const int FadeWindowMs = 550;

        private readonly System.Windows.Forms.Timer _timer;
        private readonly Font _titleFont;
        private readonly Font _badgeFont;
        private readonly Font _subFont;
        private readonly Font _metricFont;
        private readonly Font _warnFont;

        private HudToastPayload _toast;
        private double _targetOpacity = 0.92;
        private DateTime _dismissAtUtc = DateTime.UtcNow;
        private int _totalDurationMs = 6000;

        public HudOverlayForm() {
            FormBorderStyle = FormBorderStyle.None;
            ShowInTaskbar = false;
            TopMost = true;
            StartPosition = FormStartPosition.Manual;
            DoubleBuffered = true;
            BackColor = Color.FromArgb(18, 20, 26);
            Opacity = 0.0;
            Location = new Point(-32000, -32000);
            Size = new Size(CardWidth, 96);
            SetStyle(ControlStyles.OptimizedDoubleBuffer | ControlStyles.AllPaintingInWmPaint | ControlStyles.UserPaint, true);

            _titleFont = new Font("Segoe UI", 10.5f, FontStyle.Bold);
            _badgeFont = new Font("Segoe UI", 7.5f, FontStyle.Bold);
            _subFont = new Font("Segoe UI", 8.5f, FontStyle.Regular);
            _metricFont = new Font("Consolas", 9.0f, FontStyle.Bold);
            _warnFont = new Font("Segoe UI", 8.5f, FontStyle.Regular);

            _timer = new System.Windows.Forms.Timer();
            _timer.Interval = 30;
            _timer.Tick += OnFadeTick;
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
            if (m.Msg == HudNative.WM_MOUSEACTIVATE) {
                m.Result = new IntPtr(HudNative.MA_NOACTIVATE);
                return;
            }
            if (m.Msg == HudNative.WM_NCHITTEST) {
                m.Result = new IntPtr(HudNative.HTTRANSPARENT);
                return;
            }
            base.WndProc(ref m);
        }

        public void ShowToast(HudWireCommand cmd) {
            if (cmd == null || cmd.Toast == null) return;
            _toast = cmd.Toast;
            double op = cmd.Opacity > 0.0 ? cmd.Opacity : 0.92;
            if (op < 0.25) op = 0.25;
            if (op > 1.0) op = 1.0;
            _targetOpacity = op;

            int dur = _toast.DurationMs > 0 ? _toast.DurationMs : 6000;
            if (dur < 1000) dur = 1000;
            if (dur > 30000) dur = 30000;
            _totalDurationMs = dur;
            _dismissAtUtc = DateTime.UtcNow.AddMilliseconds(dur);

            Rectangle area = Screen.PrimaryScreen != null ? Screen.PrimaryScreen.WorkingArea : new Rectangle(0, 0, 1920, 1080);
            int width = Math.Min(CardWidth, Math.Max(260, area.Width - MarginPx * 2));
            int height = Math.Min(Math.Max(120, area.Height - MarginPx * 2), MeasureCardHeight(width));

            string corner = (cmd.Corner ?? "top_right").Trim().ToLowerInvariant();
            int x = area.Right - width - MarginPx;
            int y = area.Top + MarginPx;
            if (corner == "top_left") { x = area.Left + MarginPx; y = area.Top + MarginPx; }
            else if (corner == "bottom_right") { x = area.Right - width - MarginPx; y = area.Bottom - height - MarginPx; }
            else if (corner == "bottom_left") { x = area.Left + MarginPx; y = area.Bottom - height - MarginPx; }

            Size = new Size(width, height);
            Location = new Point(x, y);
            Opacity = _targetOpacity;
            HudNative.SetWindowPos(Handle, HudNative.HWND_TOPMOST, x, y, width, height, HudNative.SWP_NOACTIVATE | HudNative.SWP_SHOWWINDOW);
            HudNative.ShowWindow(Handle, HudNative.SW_SHOWNOACTIVATE);
            Invalidate();
            _timer.Start();
        }

        private void OnFadeTick(object sender, EventArgs e) {
            double remainingMs = (_dismissAtUtc - DateTime.UtcNow).TotalMilliseconds;
            if (remainingMs <= 0.0) {
                _timer.Stop();
                Opacity = 0.0;
                HudNative.ShowWindow(Handle, HudNative.SW_HIDE);
                return;
            }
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
                for (int i = 0; i < _toast.Metrics.Length && i < 6; i++) {
                    if (!string.IsNullOrEmpty(_toast.Metrics[i])) h += MeasureLineHeight(_toast.Metrics[i], _metricFont, contentW) + 3;
                }
            }
            if (_toast.Warnings != null && _toast.Warnings.Length > 0) {
                h += 5;
                for (int i = 0; i < _toast.Warnings.Length && i < 4; i++) {
                    if (!string.IsNullOrEmpty(_toast.Warnings[i])) h += MeasureLineHeight("! " + _toast.Warnings[i], _warnFont, contentW) + 3;
                }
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
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.TextRenderingHint = TextRenderingHint.ClearTypeGridFit;
            Color accent = ToneColor(_toast != null ? _toast.Tone : "info");

            using (SolidBrush bg = new SolidBrush(Color.FromArgb(18, 20, 26))) g.FillRectangle(bg, 0, 0, Width, Height);
            using (SolidBrush bar = new SolidBrush(accent)) g.FillRectangle(bar, 0, 0, 4, Height);
            using (Pen border = new Pen(Color.FromArgb(52, 56, 70), 1f)) g.DrawRectangle(border, 0, 0, Width - 1, Height - 1);
            if (_toast == null) return;

            int x = 14;
            int y = 11;
            int contentW = Math.Max(140, Width - 26);

            string badge = KindBadgeText(_toast.Kind);
            Size badgeSize = TextRenderer.MeasureText(badge, _badgeFont);
            int badgeW = badgeSize.Width + 8;
            int badgeH = badgeSize.Height + 2;
            Rectangle badgeRect = new Rectangle(Width - badgeW - 12, y, badgeW, badgeH);
            using (SolidBrush badgeBg = new SolidBrush(Color.FromArgb(34, 38, 49)))
            using (Pen badgeBorder = new Pen(Color.FromArgb(110, accent), 1f)) {
                g.FillRectangle(badgeBg, badgeRect);
                g.DrawRectangle(badgeBorder, badgeRect);
            }
            TextRenderer.DrawText(g, badge, _badgeFont, badgeRect, accent, TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPadding);

            int titleW = Math.Max(100, contentW - badgeW - 10);
            string title = _toast.Title ?? "";
            int titleH = MeasureLineHeight(title, _titleFont, titleW);
            TextRenderer.DrawText(g, title, _titleFont, new Rectangle(x, y, titleW, titleH + 2), Color.FromArgb(243, 239, 230), TextFormatFlags.WordBreak | TextFormatFlags.NoPadding);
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
            if (barW > 0) {
                using (SolidBrush prog = new SolidBrush(Color.FromArgb(160, accent))) g.FillRectangle(prog, 4, Height - 3, barW, 3);
            }
        }

        protected override void Dispose(bool disposing) {
            if (disposing) {
                _timer.Stop();
                _timer.Dispose();
                _titleFont.Dispose();
                _badgeFont.Dispose();
                _subFont.Dispose();
                _metricFont.Dispose();
                _warnFont.Dispose();
            }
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
                        if (cmd.PlayAudio && cmd.Toast != null && !string.IsNullOrEmpty(cmd.Toast.Chime)) {
                            HudAudioCues.Play(cmd.Toast.Chime);
                        }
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

            Console.Out.WriteLine("READY");
            Console.Out.Flush();
            Application.Run();
            form.Dispose();
        }

        private static HudWireCommand ParseCommand(string jsonLine) {
            try {
                byte[] bytes = Encoding.UTF8.GetBytes(jsonLine);
                using (MemoryStream ms = new MemoryStream(bytes)) return (HudWireCommand)Serializer.ReadObject(ms);
            } catch { return null; }
        }
    }
}
"#;

/// Return the full embedded C# 5.0 source for the Win32 click-through WinForms HUD overlay.
pub fn build_hud_overlay_csharp() -> String {
    format!("{HUD_CORE_CSHARP}\n{HUD_FORM_CSHARP}")
}

/// Build the persistent PowerShell script that decompresses and compiles the embedded C# 5.0
/// WinForms click-through overlay and PCM WAV audio player, staying well under Windows' command
/// line length limit when UTF-16LE Base64 encoded.
pub fn build_hud_overlay_script() -> String {
    let source = build_hud_overlay_csharp();
    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    let _ = gz.write_all(source.as_bytes());
    let compressed = gz.finish().unwrap_or_default();
    let b64 = BASE64_STD.encode(compressed);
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
