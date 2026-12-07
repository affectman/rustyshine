using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Windows.Forms;

// Built into a temporary profile by verify-moonlight.py. Each launch is observable
// independently of the host, including an accidental duplicate on resume.
class DisplayMotion : Form {
    readonly Stopwatch elapsed = Stopwatch.StartNew();
    readonly Timer timer = new Timer { Interval = 16 };
    readonly bool captureMarker = Environment.GetEnvironmentVariable("RUSTYSHINE_QA_MARKER") == "1";
    readonly string marker = "motion-" + Process.GetCurrentProcess().Id + ".running";

    DisplayMotion() {
        Text = "Rustyshine display verification";
        ClientSize = new Size(400, 240);
        StartPosition = FormStartPosition.CenterScreen;
        DoubleBuffered = true;
        if (captureMarker) {
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.Manual;
            TopMost = true;
        }
        File.WriteAllText(marker, "");
        File.AppendAllText("motion-pids.txt", Process.GetCurrentProcess().Id + Environment.NewLine);
        timer.Tick += (sender, args) => {
            if (File.Exists("stop-motion") || elapsed.Elapsed.TotalMinutes > 7) Close();
            else {
                if (captureMarker) Location = new Point(64, 64);
                Invalidate();
            }
        };
        FormClosed += (sender, args) => { timer.Stop(); File.Delete(marker); };
        timer.Start();
    }

    protected override void OnPaint(PaintEventArgs e) {
        e.Graphics.Clear(Color.MidnightBlue);
        int x = (int)(elapsed.ElapsedMilliseconds / 3 % ClientSize.Width);
        e.Graphics.FillRectangle(Brushes.SpringGreen, x, 40, 32, 160);
    }

    [STAThread]
    static void Main() { Application.Run(new DisplayMotion()); }
}
