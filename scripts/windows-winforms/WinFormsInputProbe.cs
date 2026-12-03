using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Threading.Tasks;
using System.Windows.Forms;

public static class WinFormsInputProbe
{
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern IntPtr GetFocus();
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags, int x, int y, uint data, UIntPtr extra);
    [DllImport("user32.dll")] static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string windowClass, string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out int pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern IntPtr GetModuleHandle(string name);

    // The first five ITfThreadMgr methods in msctf.h, through GetFocus.
    [ComImport, Guid("AA80E801-2021-11D2-93E0-0060B067B86E"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface ITfThreadMgr {
        void Activate(out uint client);
        void Deactivate();
        void CreateDocumentMgr(out IntPtr document);
        void EnumDocumentMgrs(out IntPtr documents);
        [PreserveSig] int GetFocus(out IntPtr document);
    }

    [DllImport("msctf.dll")] static extern int TF_GetThreadMgr(out ITfThreadMgr manager);

    static bool HasDocumentFocus()
    {
        ITfThreadMgr manager;
        Marshal.ThrowExceptionForHR(TF_GetThreadMgr(out manager));
        if (manager == null) return false;
        IntPtr document;
        Marshal.ThrowExceptionForHR(manager.GetFocus(out document));
        if (document == IntPtr.Zero) return false;
        Marshal.Release(document);
        return true;
    }

    // Calling Focus() on an already-focused EDIT does not deliver WM_SETFOCUS.
    // Give this form's editor a real focus transition after TSF activation.
    public static async Task FocusEditor(TextBox editor, Button focusButton)
    {
        if (!focusButton.Focus()) throw new InvalidOperationException("Could not focus the test form's button");
        await Task.Yield();
        if (!editor.Focus()) throw new InvalidOperationException("Could not return focus to the test editor");
        await WaitFor(() => Focused(editor) && HasDocumentFocus(), "Expected TSF document focus on the editor");
    }

    static bool Focused(TextBox editor)
    {
        return GetForegroundWindow() == editor.FindForm().Handle && GetFocus() == editor.Handle;
    }

    static void Press(TextBox editor, byte key, bool windowsKey)
    {
        if (!Focused(editor)) throw new InvalidOperationException("Test editor lost keyboard focus");
        if (windowsKey) keybd_event(0x5B, 0, 1, UIntPtr.Zero);
        keybd_event(key, 0, 0, UIntPtr.Zero);
        keybd_event(key, 0, 2, UIntPtr.Zero);
        if (windowsKey) keybd_event(0x5B, 0, 3, UIntPtr.Zero);
    }

    static async Task WaitFor(Func<bool> predicate, string expectation)
    {
        var elapsed = Stopwatch.StartNew();
        while (!predicate()) {
            if (elapsed.ElapsedMilliseconds >= 5000) throw new TimeoutException(expectation);
            await Task.Delay(40);
        }
    }

    static int Language() { return InputLanguage.CurrentInputLanguage.Culture.LCID; }

    static async Task SelectLanguage(TextBox editor, int language)
    {
        if (Language() != language) {
            Press(editor, 0x20, true); // Win+Space with the test form in the foreground.
            await WaitFor(() => Language() == language && Focused(editor),
                          "Expected input language " + language + " on the editor thread");
        }
    }

    static bool CandidateVisible(int hostPid)
    {
        var window = IntPtr.Zero;
        while ((window = FindWindowEx(IntPtr.Zero, window, "MyWubiCandidateWindow", null)) != IntPtr.Zero) {
            int owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner == hostPid && IsWindowVisible(window)) return true;
        }
        return false;
    }

    // Measure the final Space key through the real EDIT TextChanged event.
    // Candidate rendering and the deliberate wait between words are outside this interval.
    static async Task<double> MeasureCommit(TextBox editor, int pid, string expected)
    {
        Press(editor, 0x41, false);
        await WaitFor(() => CandidateVisible(pid), "Missing candidate while measuring commits");
        var elapsed = new Stopwatch();
        var changed = new TaskCompletionSource<double>();
        EventHandler handler = (sender, args) => {
            if (editor.Text == expected) changed.TrySetResult(elapsed.Elapsed.TotalMilliseconds);
        };
        editor.TextChanged += handler;
        try {
            elapsed.Start();
            Press(editor, 0x20, false);
            if (await Task.WhenAny(changed.Task, Task.Delay(5000)) != changed.Task)
                throw new TimeoutException("Commit did not reach the editor");
            await WaitFor(() => !CandidateVisible(pid) && Focused(editor) &&
                          editor.SelectionLength == 0 && editor.SelectionStart == expected.Length,
                          "Invalid focus or selection after measured commit");
            return await changed.Task;
        } finally {
            editor.TextChanged -= handler;
        }
    }

    public static async Task<string> Run(TextBox editor, Button focusButton, bool measureLatency, string wordCode = null, string word = null, bool checkPinyin = false)
    {
        var form = editor.FindForm();
        try {
            await Task.Yield(); // Let ShowDialog finish its initial focus processing.
            if (!Focused(editor)) {
                var point = editor.PointToScreen(new Point(editor.ClientSize.Width / 2, editor.ClientSize.Height / 2));
                Cursor.Position = point;
                if (WindowFromPoint(point) != editor.Handle) throw new InvalidOperationException("Test editor is covered");
                mouse_event(2, 0, 0, 0, UIntPtr.Zero);
                mouse_event(4, 0, 0, 0, UIntPtr.Zero);
            }
            await WaitFor(() => Focused(editor), "Expected focused WinForms TextBox");
            await SelectLanguage(editor, 0x0409);
            int pid = Process.GetCurrentProcess().Id;
            Press(editor, 0x41, false);
            await WaitFor(() => editor.Text == "a" && !CandidateVisible(pid),
                          "Expected literal a without a MyWubi candidate");
            Press(editor, 0x20, false);
            await WaitFor(() => editor.Text == "a ", "US keyboard should produce a literal letter and space");
            var results = new List<string> { "US [" + editor.Text + "]" };
            editor.Clear();

            await SelectLanguage(editor, 0x0804);
            await FocusEditor(editor, focusButton);
            await WaitFor(() => GetModuleHandle("im_engine_x86.dll") != IntPtr.Zero,
                          "MyWubi x86 was not loaded in the WinForms host");
            foreach (string expected in new[] { "\u5de5", "\u5de5\u5de5" }) {
                Press(editor, 0x41, false);
                await WaitFor(() => CandidateVisible(pid), "Expected MyWubi candidate in the host process");
                Press(editor, 0x20, false);
                await WaitFor(() => !CandidateVisible(pid) && editor.Text == expected &&
                              editor.SelectionStart == expected.Length && editor.SelectionLength == 0 &&
                              Focused(editor), "Expected committed text and collapsed caret: " + expected);
                results.Add(String.Format("MyWubi x86 [{0}] caret={1} selected={2}",
                                         editor.Text, editor.SelectionStart, editor.SelectionLength));
            }
            if (!String.IsNullOrEmpty(wordCode)) {
                string expected = editor.Text + word;
                foreach (char c in wordCode) {
                    Press(editor, (byte)Char.ToUpperInvariant(c), false);
                    await Task.Delay(70);
                }
                Press(editor, 0x20, false);
                await WaitFor(() => editor.Text == expected && Focused(editor) &&
                               editor.SelectionStart == expected.Length && editor.SelectionLength == 0,
                               "New user word did not commit into the host");
                results.Add("User word [" + word + "] caret=" + editor.SelectionStart);
            }
            if (checkPinyin) {
                string expected = editor.Text + "\u4f60";
                Press(editor, 0xC0, false); // The fixture binds the mode chooser to the grave key.
                await WaitFor(() => CandidateVisible(pid), "Missing temporary input menu");
                foreach (byte key in new byte[] { 0x31, 0x4E, 0x49, 0x20 }) { // 1, n, i, Space
                    Press(editor, key, false);
                    await Task.Delay(70);
                }
                await WaitFor(() => editor.Text == expected && Focused(editor) &&
                               editor.SelectionStart == expected.Length && editor.SelectionLength == 0,
                               "Temporary pinyin did not commit the fixture word into the host");
                results.Add("Temporary pinyin [ni -> \u4f60] caret=" + editor.SelectionStart);
            }
            if (measureLatency) {
                var times = new List<double>();
                for (int i = 0; i < 100; i++) {
                    string expected = editor.Text + "\u5de5";
                    times.Add(await MeasureCommit(editor, pid, expected));
                }
                times.Sort();
                results.Add(String.Format(System.Globalization.CultureInfo.InvariantCulture,
                    "Space to TextChanged (100 commits) P50={0:F2} ms P99={1:F2} ms", times[49], times[98]));
            }
            return "PASS: " + String.Join(", ", results);
        } finally {
            form.Close();
        }
    }
}
