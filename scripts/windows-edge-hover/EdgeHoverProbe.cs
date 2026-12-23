// Build on Windows with .NET Framework 4.x csc /platform:x64 /optimize+.
// Observe only the foreground Edge window and its own visible MyWubi candidate.
// No global input hooks, text, window titles, browser memory dumps or TSF changes.
using System;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Microsoft.Win32;

internal static class EdgeHoverProbe
{
    [StructLayout(LayoutKind.Sequential)]
    internal struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)]
    internal struct Rect {
        public int L, T, R, B;
        public bool Contains(Point p) { return p.X >= L && p.X < R && p.Y >= T && p.Y < B; }
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Gui {
        public int Size, Flags;
        public IntPtr Active, Focus, Capture, Menu, Move, Caret;
        public Rect CaretRect;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct LastInput { public uint Size, Tick; }
    // wct.h WAITCHAIN_NODE_INFO. Read only the thread branch of the union.
    [StructLayout(LayoutKind.Explicit, Size = 280)]
    struct Node {
        [FieldOffset(0)] public int Kind;
        [FieldOffset(4)] public int Status;
        [FieldOffset(8)] public uint Pid;
        [FieldOffset(12)] public uint Tid;
        [FieldOffset(16)] public uint WaitMs;
        [FieldOffset(20)] public uint Switches;
    }

    [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr hwnd, uint cmd);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool GetCursorPos(out Point p);
    [DllImport("user32.dll")] static extern bool GetLastInputInfo(ref LastInput input);
    [DllImport("user32.dll", SetLastError = true)] static extern bool GetGUIThreadInfo(uint tid, ref Gui gui);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern IntPtr SendMessageTimeout(IntPtr w, uint msg, IntPtr wp, IntPtr lp, uint flags, uint ms, out IntPtr result);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern IntPtr OpenThreadWaitChainSession(uint flags, IntPtr callback);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool GetThreadWaitChain(IntPtr session, UIntPtr context, uint flags, uint tid,
        ref uint count, [Out] Node[] nodes, out bool cycle);
    [DllImport("advapi32.dll")] static extern void CloseThreadWaitChainSession(IntPtr session);
    [DllImport("kernel32.dll")] static extern IntPtr OpenThread(uint access, bool inherit, uint tid);
    [DllImport("kernel32.dll")] static extern bool GetThreadTimes(IntPtr thread, out long start,
        out long end, out long kernel, out long user);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);

    const string CandidateClass = "MyWubiCandidateWindow";
    const int Duration = 75000;
    static readonly Stopwatch clock = new Stopwatch();
    static StreamWriter log;
    static IntPtr session;
    static int observations, hitClient, hitThrough, failed;
    static long longest;

    static void Note(string s) { log.WriteLine("{0,6}ms {1}", clock.ElapsedMilliseconds, s); }
    static string Id(IntPtr w) { return w.ToInt64().ToString("X"); }

    static bool IsEdge(uint pid) {
        try {
            using (var process = Process.GetProcessById((int)pid))
                return String.Equals(process.ProcessName, "msedge", StringComparison.OrdinalIgnoreCase);
        } catch (ArgumentException) { return false; }
          catch (InvalidOperationException) { return false; }
          catch (System.ComponentModel.Win32Exception) { return false; }
    }

    static void Versions(uint pid) {
        // Only report these modules' numeric versions. An update can leave two
        // generations loaded in the same browser. Do not infer which one is active.
        try {
            var result = new StringBuilder();
            using (var process = Process.GetProcessById((int)pid)) {
                foreach (ProcessModule m in process.Modules) {
                    using (m) {
                        string name = m.ModuleName.ToLowerInvariant();
                        if (name != "msedge.exe" && name != "im_engine.dll" && name != "tip_entry.dll") continue;
                        var v = m.FileVersionInfo;
                        result.AppendFormat(" {0}={1}.{2}.{3}.{4}", name, v.FileMajorPart, v.FileMinorPart,
                            v.FileBuildPart, v.FilePrivatePart);
                    }
                }
            }
            Note("loaded pid=" + pid + result);
        } catch (Exception e) { Note("versions-unavailable=" + e.GetType().Name); }
    }

    static string Queue(uint tid) {
        var g = new Gui { Size = Marshal.SizeOf(typeof(Gui)) };
        if (!GetGUIThreadInfo(tid, ref g)) return "gui-error=" + Marshal.GetLastWin32Error();
        return "focus=" + Id(g.Focus) + " capture=" + Id(g.Capture) + " flags=" + g.Flags;
    }

    static string ThreadState(uint tid) {
        var line = new StringBuilder("tid=" + tid);
        IntPtr thread = OpenThread(0x800, false, tid); // THREAD_QUERY_LIMITED_INFORMATION
        if (thread != IntPtr.Zero) {
            try {
                long start, end, kernel, user;
                if (GetThreadTimes(thread, out start, out end, out kernel, out user))
                    line.AppendFormat(" cpu-us={0}", (kernel + user) / 10);
            } finally { CloseHandle(thread); }
        }
        if (session == IntPtr.Zero) return line.ToString();
        var nodes = new Node[16];
        uint count = (uint)nodes.Length;
        bool cycle;
        if (!GetThreadWaitChain(session, UIntPtr.Zero, 0, tid, ref count, nodes, out cycle))
            return line + " wct-error=" + Marshal.GetLastWin32Error();
        line.Append(" wct=");
        for (int i = 0; i < count; ++i) {
            Node n = nodes[i];
            if (i > 0) line.Append(">");
            line.AppendFormat("{0}/{1}", n.Kind, n.Status);
            if (n.Kind == 8) line.AppendFormat("@{0}/{1}:wait={2}:cs={3}", n.Pid, n.Tid, n.WaitMs, n.Switches);
        }
        if (cycle) line.Append(" cycle");
        return line.ToString();
    }

    // A synchronous query can wake a blocked queue. Always log the untouched
    // interval first. These messages never select a candidate or change ownership.
    internal static string Query(IntPtr w, uint msg, IntPtr param) {
        IntPtr result;
        var timer = Stopwatch.StartNew();
        if (SendMessageTimeout(w, msg, IntPtr.Zero, param, 0x23, 120, out result) == IntPtr.Zero) {
            int error = Marshal.GetLastWin32Error();
            failed++;
            return "failed-" + error + "@" + timer.ElapsedMilliseconds + "ms";
        }
        string kind = "ok";
        if (msg == 0x84) {
            if (result.ToInt64() == -1) { kind = "HTTRANSPARENT"; hitThrough++; }
            else if (result.ToInt64() == 1) { kind = "HTCLIENT"; hitClient++; }
            else kind = "hit-" + result;
        }
        return kind + "@" + timer.ElapsedMilliseconds + "ms";
    }

    internal static IntPtr Pack(Point p) {
        return new IntPtr(unchecked((p.Y << 16) | (p.X & 65535)));
    }

    static IntPtr VisibleCandidate(uint edgePid, out uint tid, out Rect rect) {
        IntPtr w = IntPtr.Zero;
        for (int i = 0; i < 128; ++i) {
            w = FindWindowEx(IntPtr.Zero, w, CandidateClass, null);
            if (w == IntPtr.Zero) break;
            uint pid;
            tid = GetWindowThreadProcessId(w, out pid);
            if (tid != 0 && pid == edgePid && IsWindowVisible(w) && GetWindowRect(w, out rect)) return w;
        }
        tid = 0;
        rect = new Rect();
        return IntPtr.Zero;
    }

    static void Observe() {
        IntPtr previousWindow = IntPtr.Zero, previousCandidate = IntPtr.Zero;
        uint edgePid = 0, versionPid = 0;
        var input = new LastInput { Size = (uint)Marshal.SizeOf(typeof(LastInput)) };
        uint? lastTick = null;
        long since = -1, nextQuery = 0, nextReport = 0;
        string previousState = null;
        int changes = 0;
        while (clock.ElapsedMilliseconds < Duration) {
            Thread.Sleep(45);
            if (!Console.IsInputRedirected && Console.KeyAvailable && Console.ReadKey(true).Key == ConsoleKey.Enter) break;
            IntPtr host = GetForegroundWindow();
            uint pid;
            uint hostTid = GetWindowThreadProcessId(host, out pid);
            if (host != previousWindow || (edgePid != 0 && edgePid != pid)) {
                if (edgePid != 0) Note("edge-left");
                edgePid = hostTid != 0 && IsEdge(pid) ? pid : 0;
                if (edgePid != 0) Note("edge pid=" + pid + " hwnd=" + Id(host) + " tid=" + hostTid);
                previousWindow = host;
                previousCandidate = IntPtr.Zero;
                since = -1;
                lastTick = null;
            }
            if (edgePid == 0 || hostTid == 0) continue;
            uint tid;
            Rect r;
            IntPtr candidate = VisibleCandidate(edgePid, out tid, out r);
            if (candidate != previousCandidate) {
                if (previousCandidate != IntPtr.Zero) Note("candidate-hidden");
                previousCandidate = candidate;
                since = -1;
                previousState = null;
                lastTick = null;
                changes = 0;
                if (candidate != IntPtr.Zero) {
                    observations++;
                    Note("candidate=" + Id(candidate) + " tid=" + tid);
                    if (versionPid != pid) { Versions(pid); versionPid = pid; }
                }
            }
            if (candidate == IntPtr.Zero) continue;
            long now = clock.ElapsedMilliseconds;
            Point p;
            bool known = GetCursorPos(out p);
            bool over = known && r.Contains(p);
            if (over && since < 0) { since = now; nextQuery = now + 1500; }
            if (!over) since = -1;
            long dwell = over ? now - since : 0;
            longest = Math.Max(longest, dwell);
            if (GetLastInputInfo(ref input)) {
                if (lastTick.HasValue && lastTick.Value != input.Tick) changes++;
                lastTick = input.Tick;
            }
            IntPtr owner = GetWindow(candidate, 4); // GW_OWNER
            string state = "pointer=" + (over ? "inside" : known ? "outside" : "unknown") +
                " size=" + (r.R-r.L) + "x" + (r.B-r.T) + " owner=" + Id(owner) +
                " host(" + Queue(hostTid) + ") candidate(" + Queue(tid) + ")";
            if (now >= nextReport || state != previousState || (over && now >= nextQuery)) {
                string relative = over ? " relative=" + (p.X-r.L) + "," + (p.Y-r.T) : "";
                Note(state + relative + " dwell-ms=" + dwell + " input-tick-changes=" + changes);
                changes = 0;
                Note("host " + ThreadState(hostTid));
                Note("candidate " + ThreadState(tid));
                previousState = state;
                nextReport = now + 220;
            }
            if (over && now >= nextQuery && GetForegroundWindow() == host) {
                uint currentPid;
                if (GetWindowThreadProcessId(candidate, out currentPid) != tid || currentPid != pid ||
                    !IsWindowVisible(candidate)) continue;
                Note("query-start");
                string hit = Query(candidate, 0x84, Pack(p)); // WM_NCHITTEST
                string response = GetForegroundWindow() == host ? Query(host, 0, IntPtr.Zero) : "left";
                Note("candidate-hit=" + hit + " edge-null=" + response);
                nextQuery = clock.ElapsedMilliseconds + 1600;
            }
        }
        Note(String.Format("end candidates={0} longest-overlap-ms={1} through={2} client={3} query-failures={4}",
            observations, longest, hitThrough, hitClient, failed));
    }

    static int Main() {
        CultureInfo.CurrentCulture = CultureInfo.InvariantCulture;
        try {
            try { SetProcessDpiAwarenessContext(new IntPtr(-4)); }
            catch (EntryPointNotFoundException) { SetProcessDPIAware(); }
            string name = "MyWubi-Edge-" + DateTime.Now.ToString("yyyyMMdd-HHmmss") + "-" +
                Process.GetCurrentProcess().Id + ".txt";
            string path = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory), name);
            using (log = new StreamWriter(new FileStream(path, FileMode.CreateNew, FileAccess.Write, FileShare.Read), Encoding.UTF8)) {
                log.AutoFlush = true;
                const string key = @"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion";
                Note("EdgeHover v1 " + DateTimeOffset.Now.ToString("o") + " build=" +
                    Registry.GetValue(key, "CurrentBuild", "?") + "." + Registry.GetValue(key, "UBR", "?"));
                Console.WriteLine("MyWubi  |  Edge 地址栏测试（75 秒）\n");
                Console.WriteLine("1. 切到 Edge，按 Ctrl+L，选 MyWubi。鼠标放远，打几组 a 加空格。");
                Console.WriteLine("2. 再打 a，移到候选框上半部空白处。反复按 a 和空格，保持 5 秒。");
                Console.WriteLine("3. 卡住可按 Alt+Tab 切走再切回。在第二个候选文字上重复一次。");
                Console.WriteLine("4. 不要按回车搜索。切回此窗口按回车结束，或等自动结束。");
                Console.WriteLine("\n只记录窗口、线程、相对位置与输入活动，不采集输入内容或网页。");
                Console.WriteLine("请发桌面上的文件 " + name);
                session = OpenThreadWaitChainSession(0, IntPtr.Zero);
                if (session == IntPtr.Zero) Note("wct-unavailable=" + Marshal.GetLastWin32Error());
                clock.Start();
                try { Observe(); }
                finally { if (session != IntPtr.Zero) CloseThreadWaitChainSession(session); }
            }
            Console.WriteLine(longest < 1500 ? "未观察到持续悬停。请重新运行并让指针在候选框上停留至少 5 秒。" : "采样已结束。");
            Thread.Sleep(2400);
            return 0;
        } catch (Exception e) {
            Console.Error.WriteLine("采样中断：" + e.Message);
            Thread.Sleep(6000);
            return 1;
        }
    }
}
