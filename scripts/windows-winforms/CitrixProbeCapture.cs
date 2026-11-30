using System;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Windows.Forms;
using Microsoft.Win32.SafeHandles;

// A normal word or an idle pause can leave the editor quiet. Require new input
// from two separate sampler polls during the same quiet interval.
internal sealed class InputStallDetector
{
    private long editorTime = -1;
    private long firstInput;
    private long lastSample;
    private int observedInputs;
    private int samples;

    public void Reset() { editorTime = -1; }

    public bool ShouldCapture(long now, long editorProgress, bool inputChanged)
    {
        if (editorTime != editorProgress) {
            editorTime = editorProgress;
            samples = observedInputs = 0;
        }
        if (inputChanged && observedInputs++ == 0) firstInput = now;
        if (observedInputs < 2 || samples >= 2 || now - firstInput < 1000 ||
            (samples > 0 && now - lastSample < 1800)) return false;
        samples++;
        lastSample = now;
        return true;
    }
}

// Build the standalone comparison with /define:OWNER_TRIAL. Both messages
// go through the installed MyWubi candidate's SET_OWNER handler (0.15.4).
internal sealed class CitrixOwnerTrial
{
    private const uint SetOwner = 0x8001;
    private readonly int pid = Process.GetCurrentProcess().Id;
    private IntPtr candidate;
    private IntPtr baselineOwner;
    private IntPtr lastOwner;
    private long baselineProgress;
    private bool released;

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string name, string title);
    [DllImport("user32.dll")] private static extern IntPtr GetWindow(IntPtr window, uint command);
    [DllImport("user32.dll")] private static extern IntPtr GetAncestor(IntPtr window, uint flags);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll", EntryPoint = "PostMessageW", SetLastError = true)]
    private static extern bool PostMessage(IntPtr window, uint msg, IntPtr wp, IntPtr lp);

    public void Leave() { candidate = IntPtr.Zero; }

    public void Poll(IntPtr form, uint uiThread, long progress, bool trigger, Action<string> record)
    {
        if (candidate != IntPtr.Zero) {
            uint process;
            uint thread = GetWindowThreadProcessId(candidate, out process);
            if (thread == 0 || thread == uiThread || process != pid) { Leave(); return; }
            IntPtr owner = GetWindow(candidate, 4); // GW_OWNER
            if (lastOwner != owner) {
                record("owner-observed=" + owner.ToInt64());
                lastOwner = owner;
            }
            if (progress != baselineProgress) {
                record("editor-progress after=" + (released ? "release" : "same-owner"));
                Leave();
            } else if (trigger && !released && owner == baselineOwner) {
                released = PostMessage(candidate, SetOwner, IntPtr.Zero, IntPtr.Zero);
                record("release posted=" + released);
            }
            return;
        }
        if (!trigger || progress == 0) return;
        IntPtr found = IntPtr.Zero;
        while ((found = FindWindowEx(IntPtr.Zero, found, "MyWubiCandidateWindow", null)) != IntPtr.Zero) {
            uint process;
            uint thread = GetWindowThreadProcessId(found, out process);
            if (process != pid || thread == 0 || thread == uiThread) continue;
            IntPtr owner = GetWindow(found, 4);
            if (owner == IntPtr.Zero || GetAncestor(owner, 2) != form) continue; // GA_ROOT
            if (!PostMessage(found, SetOwner, IntPtr.Zero, owner)) break;
            candidate = found;
            lastOwner = baselineOwner = owner;
            baselineProgress = progress;
            released = false;
            record("same-owner posted candidate-tid=" + thread + " owner=" + owner.ToInt64());
            return;
        }
        record("trial skipped: no eligible owned candidate");
    }

}

internal static class CitrixProbeCapture
{
    [DllImport("dbghelp.dll", SetLastError = true)]
    [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
    private static extern bool MiniDumpWriteDump(IntPtr process, uint pid, SafeFileHandle file,
        uint type, IntPtr exception, IntPtr streams, IntPtr callback);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string name, string title);
    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);

    private static uint CandidateThread(int childPid)
    {
        IntPtr window = IntPtr.Zero;
        while ((window = FindWindowEx(IntPtr.Zero, window, "MyWubiCandidateWindow", null)) != IntPtr.Zero) {
            uint pid;
            uint thread = GetWindowThreadProcessId(window, out pid);
            if (pid == childPid) return thread;
        }
        return 0;
    }

    private static void WriteSample(Process child, ZipArchive archive, string stamp, TextWriter notes)
    {
        // Only the child editor launched below can be sampled. There is no PID argument.
        string temporary = Path.Combine(Path.GetTempPath(), Guid.NewGuid().ToString("N") + ".tmp");
        using (var dump = new FileStream(temporary, FileMode.CreateNew, FileAccess.ReadWrite,
                    FileShare.None, 8192, FileOptions.DeleteOnClose)) {
            uint candidate = CandidateThread(child.Id);
            var duration = Stopwatch.StartNew();
            // Filter stack memory and module paths. Keep the thread stacks for offline analysis.
            const uint flags = 0x08 | 0x80 | 0x400 | 0x1000;
            if (!MiniDumpWriteDump(child.Handle, (uint)child.Id, dump.SafeFileHandle, flags,
                        IntPtr.Zero, IntPtr.Zero, IntPtr.Zero)) {
                notes.WriteLine("sample {0} failed HRESULT=0x{1:X8}", stamp, Marshal.GetLastWin32Error());
                return;
            }
            notes.WriteLine("sample {0} saved; candidate-tid={1} (0=unobserved); capture-ms={2}",
                stamp, candidate, duration.ElapsedMilliseconds);
            dump.Position = 0;
            var entry = archive.CreateEntry("stack-" + stamp + "ms.dmp", CompressionLevel.Fastest);
            using (var output = entry.Open()) dump.CopyTo(output);
        }
    }

    public static void Run()
    {
        var desktop = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
        var name = "MyWubi-Citrix-" + DateTime.Now.ToString("yyyyMMdd-HHmmss") + "-" +
                   Process.GetCurrentProcess().Id;
        var partial = Path.Combine(Path.GetTempPath(), name + ".zip");
        var start = new ProcessStartInfo(Assembly.GetExecutingAssembly().Location, "--editor") {
            UseShellExecute = false, RedirectStandardOutput = true
        };
        using (var file = new FileStream(partial, FileMode.CreateNew, FileAccess.Write, FileShare.None))
        using (var archive = new ZipArchive(file, ZipArchiveMode.Create))
        using (var child = Process.Start(start)) {
            var notes = new StringWriter(CultureInfo.InvariantCulture);
            notes.WriteLine("editor pid=" + child.Id);
            int attempts = 0;
            string line;
            while ((line = child.StandardOutput.ReadLine()) != null) {
                long stamp;
                if (line.StartsWith("sample ") && long.TryParse(line.Substring(7), out stamp) &&
                    stamp >= 0 && attempts < 12) {
                    attempts++;
                    try { WriteSample(child, archive, stamp.ToString(CultureInfo.InvariantCulture), notes); }
                    catch (Exception error) { notes.WriteLine("sample failed: " + error.Message); }
                } else if (line.StartsWith("log ")) {
                    var trace = line.Substring(4);
                    if (Path.GetFileName(trace) == trace && trace.StartsWith("MyWubi-input-probe-v3-") &&
                        trace.EndsWith("-" + child.Id + ".log"))
                        archive.CreateEntryFromFile(Path.Combine(Path.GetTempPath(), trace), "input.log");
                }
            }
            child.WaitForExit();
            notes.WriteLine("editor exit={0}; capture attempts={1}/12", child.ExitCode, attempts);
            using (var writer = new StreamWriter(archive.CreateEntry("capture.txt").Open()))
                writer.Write(notes.ToString());
        }
        try {
            File.Move(partial, Path.Combine(desktop, name + ".zip"));
        } catch (IOException) {
            MessageBox.Show(partial, "采样包已保存在临时目录");
        } catch (UnauthorizedAccessException) {
            MessageBox.Show(partial, "采样包已保存在临时目录");
        }
    }
}
