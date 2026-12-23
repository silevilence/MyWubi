using System;
using System.Diagnostics;
using System.Threading;
using System.Windows.Forms;

// A hidden window on a separate thread. No foreground change or keyboard input.
internal sealed class Verify : NativeWindow
{
    static readonly ManualResetEvent ready = new ManualResetEvent(false);
    static readonly ManualResetEvent resume = new ManualResetEvent(false);
    static IntPtr window;

    protected override void WndProc(ref Message m) {
        if (m.Msg == 0x84) {
            int x = (short)m.LParam.ToInt32(), y = m.LParam.ToInt32() >> 16;
            if (y == -20) resume.WaitOne(2000);
            m.Result = new IntPtr(x < 0 ? -1 : 1);
        } else if (m.Msg == 0x10) Application.ExitThread();
        else base.WndProc(ref m);
    }

    static void RunWindow() {
        var target = new Verify();
        target.CreateHandle(new CreateParams());
        window = target.Handle;
        ready.Set();
        Application.Run();
        target.DestroyHandle();
    }

    static void Check(bool ok, string message) {
        if (!ok) throw new Exception(message);
        Console.WriteLine("PASS " + message);
    }

    static string Hit(int x, int y) {
        var point = new EdgeHoverProbe.Point { X = x, Y = y };
        return EdgeHoverProbe.Query(window, 0x84, EdgeHoverProbe.Pack(point));
    }

    static void Main() {
        var r = new EdgeHoverProbe.Rect { L = -10, T = 5, R = 10, B = 9 };
        Check(r.Contains(new EdgeHoverProbe.Point { X = -10, Y = 5 }) &&
            !r.Contains(new EdgeHoverProbe.Point { X = 10, Y = 6 }) &&
            !r.Contains(new EdgeHoverProbe.Point { X = 1, Y = 9 }), "rectangle edges");
        var thread = new Thread(RunWindow) { IsBackground = true };
        thread.SetApartmentState(ApartmentState.STA);
        thread.Start();
        Check(ready.WaitOne(3000), "hidden test window");
        try {
            Check(Hit(-1, 6).StartsWith("HTTRANSPARENT@"), "transparent hit");
            Check(Hit(2, 6).StartsWith("HTCLIENT@"), "client hit");
            var timer = Stopwatch.StartNew();
            string blocked = Hit(1, -20);
            Check(blocked.StartsWith("failed-") && timer.ElapsedMilliseconds < 1000,
                "bounded wait on stalled thread " + blocked);
            resume.Set();
            Check(EdgeHoverProbe.Query(window, 0, IntPtr.Zero).StartsWith("ok@"), "recovery");
        } finally {
            resume.Set();
            EdgeHoverProbe.Query(window, 0x10, IntPtr.Zero);
            Check(thread.Join(3000), "test window closed");
        }
    }
}
