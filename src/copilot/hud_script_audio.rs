pub(super) const HUD_CORE_CSHARP: &str = r#"using System;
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
        public const int WS_EX_TOPMOST = 0x00000008;
        public const int WS_EX_TRANSPARENT = 0x00000020;
        public const int WS_EX_TOOLWINDOW = 0x00000080;
        public const int WS_EX_LAYERED = 0x00080000;
        public const int WS_EX_NOACTIVATE = 0x08000000;
        public const int SW_HIDE = 0;
        public const int SW_SHOWNOACTIVATE = 4;
        public const uint SWP_NOACTIVATE = 0x0010;
        public const uint SWP_SHOWWINDOW = 0x0040;
        public const int WM_MOUSEACTIVATE = 0x0021;
        public const int MA_NOACTIVATE = 3;
        public const int WM_NCHITTEST = 0x0084;
        public const int HTTRANSPARENT = -1;
        public static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);

        [DllImport("user32.dll")]
        public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);

        [DllImport("user32.dll")]
        public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int x, int y, int cx, int cy, uint uFlags);

        [DllImport("user32.dll")]
        public static extern bool SetProcessDPIAware();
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
                try {
                    DisposeUnlocked();
                    _activeStream = new MemoryStream(wav, false);
                    _activePlayer = new SoundPlayer(_activeStream);
                    _activePlayer.Play();
                } catch {}
            }
        }

        public static void DisposeActive() {
            lock (AudioLock) {
                try { DisposeUnlocked(); } catch {}
            }
        }

        private static void DisposeUnlocked() {
            if (_activePlayer != null) {
                _activePlayer.Stop();
                _activePlayer.Dispose();
                _activePlayer = null;
            }
            if (_activeStream != null) {
                _activeStream.Dispose();
                _activeStream = null;
            }
        }

        private static byte[] GetOrBuildWav(string key) {
            lock (AudioLock) {
                byte[] cached;
                if (WavCache.TryGetValue(key, out cached)) return cached;
            }
            double[] freqs;
            int[] durations;
            if (key == "upgrade") {
                freqs = new double[] { 523.25, 659.25, 783.99 };
                durations = new int[] { 70, 70, 120 };
            } else if (key == "downgrade") {
                freqs = new double[] { 311.13, 233.08 };
                durations = new int[] { 85, 130 };
            } else if (key == "warning") {
                freqs = new double[] { 440.0, 349.23 };
                durations = new int[] { 90, 130 };
            } else if (key == "level_up") {
                freqs = new double[] { 587.33, 739.99, 880.0, 1174.66 };
                durations = new int[] { 70, 70, 75, 160 };
            } else if (key == "quest") {
                freqs = new double[] { 523.25, 783.99 };
                durations = new int[] { 100, 150 };
            } else {
                return null;
            }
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
                bw.Write(Encoding.ASCII.GetBytes("RIFF"));
                bw.Write(36 + dataBytes);
                bw.Write(Encoding.ASCII.GetBytes("WAVEfmt "));
                bw.Write(16);
                bw.Write((short)1);
                bw.Write((short)1);
                bw.Write(sampleRate);
                bw.Write(sampleRate * 2);
                bw.Write((short)2);
                bw.Write((short)16);
                bw.Write(Encoding.ASCII.GetBytes("data"));
                bw.Write(dataBytes);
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
                        double sample = wave * amplitude * env * 0.82;
                        if (sample > 1.0) sample = 1.0;
                        if (sample < -1.0) sample = -1.0;
                        bw.Write((short)(sample * 32767.0));
                    }
                }
                bw.Flush();
                return ms.ToArray();
            }
        }
    }
"#;
