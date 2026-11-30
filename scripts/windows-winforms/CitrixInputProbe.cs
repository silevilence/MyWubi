using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;

// Build with the .NET Framework csc.exe, /target:winexe /platform:anycpu.
// Keep observations in memory while typing. Timers and forced repaints could mask the stall.
internal sealed class CitrixInputProbe : Form, IMessageFilter
{
    [StructLayout(LayoutKind.Sequential)]
    private struct LastInput { public uint Size, Tick; }

    // wct.h: two DWORDs followed by a union. Its largest member is
    // WCHAR[128], LARGE_INTEGER, BOOL, padded to an eight-byte boundary.
    [StructLayout(LayoutKind.Explicit, Size = 280)]
    private struct WaitNode {
        [FieldOffset(0)] public int Kind;
        [FieldOffset(4)] public int Status;
        [FieldOffset(8)] public uint Process;
        [FieldOffset(12)] public uint Thread;
    }

    [DllImport("user32.dll")] private static extern bool GetLastInputInfo(ref LastInput input);
    [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] private static extern int GetMessageTime();
    [DllImport("kernel32.dll")] private static extern uint GetCurrentThreadId();
    [DllImport("advapi32.dll", SetLastError = true)]
    private static extern IntPtr OpenThreadWaitChainSession(uint flags, IntPtr callback);
    [DllImport("advapi32.dll", SetLastError = true)]
    private static extern bool GetThreadWaitChain(IntPtr session, UIntPtr context, uint flags,
        uint thread, ref uint count, [Out] WaitNode[] nodes, out bool cycle);
    [DllImport("advapi32.dll")] private static extern void CloseThreadWaitChainSession(IntPtr session);

    private volatile bool closing;
    private long lastEditorEvent;
    private readonly Stopwatch elapsed = Stopwatch.StartNew();
    private readonly List<string> events = new List<string>();
    private readonly TextBox editor = new TextBox();
    private readonly string logPath = Path.Combine(Path.GetTempPath(),
        "MyWubi-input-probe-v3-" + DateTime.Now.ToString("yyyyMMdd-HHmmss") + "-" +
        Process.GetCurrentProcess().Id + ".log");

    private readonly CitrixOwnerTrial ownerTrial;

    public CitrixInputProbe(bool compareOwner = false)
    {
        Text = "MyWubi 云桌面输入测试 v3";
        ClientSize = new Size(660, 300);
        var instructions = new Label {
            AutoSize = false, Dock = DockStyle.Top, Height = 90,
            Text = "选中 MyWubi，输入几组 a 加空格，再打开 Emoji。卡住时再打三组，等五秒后切窗。" +
                   "只输入测试文字。工具会给本测试进程取线程快照，快照可能包含少量内存片段。" +
                   "\r\n\r\n关闭窗口后，桌面会出现 MyWubi-Citrix- 开头的 ZIP。"
        };
        if (compareOwner) {
            ownerTrial = new CitrixOwnerTrial();
            Text = "MyWubi 英文模式对照测试";
            logPath = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                "MyWubi-owner-" + DateTime.Now.ToString("yyyyMMdd-HHmmss") + "-" +
                Process.GetCurrentProcess().Id + ".log");
            instructions.Text = "先用 MyWubi 输入几个中文字，再按平时的方式切到英文。卡住时继续打几下，停手等六秒再切窗。" +
                "\r\n留意文字是在等待期间出现，还是在切窗时才出现。关闭窗口后，桌面会生成 MyWubi-owner 日志。";
        }
        editor.Multiline = true;
        editor.Dock = DockStyle.Fill;
        editor.TextChanged += delegate {
            Interlocked.Exchange(ref lastEditorEvent, elapsed.ElapsedMilliseconds);
            Record("text-changed length=" + editor.TextLength);
        };
        editor.GotFocus += delegate { Record("editor-focus-in"); };
        editor.LostFocus += delegate { Record("editor-focus-out"); };
        Activated += delegate { Record("window-activated"); };
        Deactivate += delegate { Record("window-deactivated"); };
        Controls.Add(editor);
        Controls.Add(instructions);
        ActiveControl = editor;
        Record((compareOwner ? "start owner trial " : "start v3 ") + DateTimeOffset.Now.ToString("o") +
               " host-bits=" + (IntPtr.Size * 8));
    }

    private void Record(string message)
    {
        lock (events) {
            events.Add(elapsed.ElapsedMilliseconds.ToString().PadLeft(8) + " ms  " + message);
        }
    }

    protected override void OnShown(EventArgs e)
    {
        base.OnShown(e);
        IntPtr window = Handle;
        uint uiThread = GetCurrentThreadId();
        Record("editor-thread=" + uiThread);
        Application.AddMessageFilter(this);
        var sampler = new Thread(() => Sample(window, uiThread));
        sampler.IsBackground = true;
        sampler.Start();
    }

    public bool PreFilterMessage(ref Message message)
    {
        // TSF can consume a key before WinForms sees it. Only measure messages
        // actually delivered to this editor and never inspect the key value.
        if (editor.IsHandleCreated && message.HWnd == editor.Handle &&
            (message.Msg == 0x100 || message.Msg == 0x101 || message.Msg == 0x102)) {
            Interlocked.Exchange(ref lastEditorEvent, elapsed.ElapsedMilliseconds);
            uint age = unchecked((uint)(Environment.TickCount - GetMessageTime()));
            Record("editor-message type=" + message.Msg + " age-ms=" + age);
        }
        return false;
    }

    private void Sample(IntPtr window, uint uiThread)
    {
        // No messages or timers are posted to the editor by this sampler.
        IntPtr session = OpenThreadWaitChainSession(0, IntPtr.Zero);
        if (session == IntPtr.Zero) Record("wait-chain unavailable error=" + Marshal.GetLastWin32Error());
        try {
            var input = new LastInput { Size = (uint)Marshal.SizeOf(typeof(LastInput)) };
            var nodes = new WaitNode[16];
            string lastChain = null;
            uint? lastTick = null;
            var detector = new InputStallDetector();
            while (!closing) {
                if (GetForegroundWindow() == window) {
                    bool changed = GetLastInputInfo(ref input) && input.Tick != lastTick;
                    if (changed) {
                        Record("session-input age-ms=" + unchecked((uint)Environment.TickCount - input.Tick));
                    }
                    long now = elapsed.ElapsedMilliseconds;
                    long progress = Interlocked.Read(ref lastEditorEvent);
                    bool trigger = detector.ShouldCapture(now, progress, changed && lastTick.HasValue);
                    if (ownerTrial != null) {
                        ownerTrial.Poll(window, uiThread, progress, trigger, Record);
                    } else if (trigger) {
                        Record("capture-request at-ms=" + now);
                        Console.WriteLine("sample " + now);
                    }
                    if (changed) lastTick = input.Tick;
                } else {
                    lastTick = null;
                    detector.Reset();
                    if (ownerTrial != null) ownerTrial.Leave();
                }
                if (session != IntPtr.Zero) {
                    string chain = ReadChain(session, uiThread, nodes);
                    if (chain != lastChain) Record("ui-wait " + chain);
                    lastChain = chain;
                }
                Thread.Sleep(200);
            }
        } finally {
            if (session != IntPtr.Zero) CloseThreadWaitChainSession(session);
        }
    }

    private static string ReadChain(IntPtr session, uint thread, WaitNode[] nodes)
    {
        uint count = (uint)nodes.Length;
        bool cycle;
        if (!GetThreadWaitChain(session, UIntPtr.Zero, 0, thread, ref count, nodes, out cycle))
            return "unavailable error=" + Marshal.GetLastWin32Error();
        var result = new StringBuilder();
        for (int i = 0; i < count; i++) {
            if (i > 0) result.Append(" -> ");
            result.AppendFormat("type={0} status={1}", nodes[i].Kind, nodes[i].Status);
            if (nodes[i].Kind == 8) result.AppendFormat(" pid={0} tid={1}", nodes[i].Process, nodes[i].Thread);
        }
        if (cycle) result.Append(" cycle");
        return result.ToString();
    }

    protected override void OnFormClosed(FormClosedEventArgs e)
    {
        closing = true;
        Application.RemoveMessageFilter(this);
        Record("closed length=" + editor.TextLength);
        try {
            bool found = false;
            using (var process = Process.GetCurrentProcess()) {
                foreach (ProcessModule module in process.Modules) {
                    if (String.Equals(module.ModuleName, "im_engine.dll", StringComparison.OrdinalIgnoreCase) ||
                        String.Equals(module.ModuleName, "im_engine_x86.dll", StringComparison.OrdinalIgnoreCase)) {
                        Record("loaded " + module.ModuleName + " version=" + module.FileVersionInfo.FileVersion);
                        found = true;
                    }
                }
            }
            if (!found) Record("MyWubi module absent at close");
        } catch (System.ComponentModel.Win32Exception) {
            Record("module check unavailable");
        }

        try {
            string[] snapshot;
            lock (events) snapshot = events.ToArray();
            File.WriteAllLines(logPath, snapshot, Encoding.UTF8);
            Console.WriteLine("log " + Path.GetFileName(logPath));
        } catch (IOException error) {
            MessageBox.Show(error.Message, "无法写入测试日志");
        } catch (UnauthorizedAccessException error) {
            MessageBox.Show(error.Message, "无法写入测试日志");
        }
        base.OnFormClosed(e);
    }

    [STAThread]
    private static void Main(string[] args)
    {
        Application.EnableVisualStyles();
        Application.SetCompatibleTextRenderingDefault(false);
#if OWNER_TRIAL
        using (var form = new CitrixInputProbe(true)) Application.Run(form);
#else
        if (args.Length == 1 && args[0] == "--editor") {
            using (var window = new CitrixInputProbe()) Application.Run(window);
        } else if (args.Length == 0) {
            try { CitrixProbeCapture.Run(); }
            catch (Exception error) { MessageBox.Show(error.Message, "MyWubi 采样未完成"); }
        }
#endif
    }
}
