// The download is one executable. Fresh installs use Velopack Setup. Upgrades
// use its package apply operation so open files outside "current" can stay open.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
using System.Threading;
using System.Windows.Forms;
using System.Xml.Linq;
using Microsoft.Win32;

internal static partial class WindowsSetup
{
    const string UninstallKey = @"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Uninstall\MyWubi";

    sealed class Options
    {
        internal string Root, Log;
        internal bool Silent, Verbose;
        internal string[] AppArgs = new string[0];

        internal Options(string[] args)
        {
            for (int i = 0; i < args.Length; i++) {
                string arg = args[i];
                if (arg == "--") { AppArgs = args.Skip(i + 1).ToArray(); break; }
                if (arg == "--silent" || arg == "-s") Silent = true;
                else if (arg == "--verbose" || arg == "-v") Verbose = true;
                else if ((arg == "--installto" || arg == "-t") && i + 1 < args.Length) Root = Path.GetFullPath(args[++i]);
                else if (arg.StartsWith("--installto=", StringComparison.Ordinal)) Root = Path.GetFullPath(arg.Substring(12));
                else if ((arg == "--log" || arg == "-l") && i + 1 < args.Length) Log = Path.GetFullPath(args[++i]);
                else if (arg.StartsWith("--log=", StringComparison.Ordinal)) Log = Path.GetFullPath(arg.Substring(6));
                else throw new ArgumentException("无法识别安装参数 " + arg);
            }
        }
    }

    [STAThread]
    static int Main(string[] args)
    {
        var options = new Options(new string[0]);
        try {
            if (args.Length == 2 && args[0] == "--provision-runtime") {
                options.Silent = true;
                return ProvisionRuntime(Path.GetFullPath(args[1]));
            }
            options = new Options(args);
            using (var gate = new Mutex(false, @"Local\MyWubi.WindowsSetup")) {
                try {
                    if (!gate.WaitOne(0)) throw new IOException("另一个 MyWubi 安装程序正在运行。");
                } catch (AbandonedMutexException) { /* The previous installer exited. */ }
                try { return Install(options); }
                finally { gate.ReleaseMutex(); }
            }
        } catch (Exception error) {
            if (!options.Silent) MessageBox.Show(error.Message, "MyWubi 安装", MessageBoxButtons.OK, MessageBoxIcon.Error);
            Console.Error.WriteLine(error.Message);
            return 1;
        }
    }

    static int Install(Options options)
    {
        string registered = Registry.GetValue(UninstallKey, "InstallLocation", null) as string;
        string root = options.Root ?? (Directory.Exists(registered) ? registered :
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "MyWubi"));
        root = Path.GetFullPath(root);
        string manifest = Path.Combine(root, "current", "sq.version");
        var flags = new List<string>();
        if (options.Silent) flags.Add("--silent");
        if (options.Verbose) flags.Add("--verbose");
        if (options.Log != null) flags.AddRange(new[] { "--log", options.Log });

        using (var payload = Assembly.GetExecutingAssembly().GetManifestResourceStream("VelopackSetup")) {
            if (File.Exists(manifest)) {
                var metadata = XDocument.Load(manifest).Descendants().Single(e => e.Name.LocalName == "metadata");
                if (Field(metadata, "id") != "MyWubi") throw new IOException("所选目录属于其他应用。");
                if (new Version(Field(metadata, "version")) > new Version(Payload.Version))
                    throw new IOException("已安装的 MyWubi 版本更新。");
                string updater = Path.Combine(root, "Update.exe");
                if (!File.Exists(updater)) throw new FileNotFoundException("已安装的 MyWubi 缺少 Update.exe。", updater);
                string package = StagePackage(root, payload);
                bool legacy = Views.Any(view => LegacyOwner(root, view));
                if (NeedsProvision(root) && RequestProvision(root) != 0) throw new IOException("首次配置更新组件未完成，可重新运行安装包。");
                if (Run(Publisher, new[] {"--apply", package, Payload.Version}) != 0)
                    throw new InvalidDataException("引擎更新失败，请检查安装包版本和发布签名后重试。");
                var apply = new[] {"apply","--root",root,"--package",package,"--silent","--norestart"};
                using (var once = Registry.CurrentUser.CreateSubKey(@"Software\Microsoft\Windows\CurrentVersion\RunOnce")) {
                    const string resume = "!MyWubiFinishMigration";
                    if (legacy || once.GetValue(resume) != null) {
                        once.SetValue(resume, Arguments(new[]{updater}.Concat(apply)));
                        if (!options.Silent) MessageBox.Show("输入法已迁入固定入口。请在方便时重启一次电脑，登录后自动完成安装。", "MyWubi 升级");
                        return options.Silent ? 3010 : 0;
                    }
                }
                // Settings and the skin editor finish the shell update on natural exit.
                if (!ShellAvailable(root)) {
                    if (!options.Silent) MessageBox.Show("新版输入引擎已启用。已打开的设置和皮肤编辑器可继续使用，退出后自动更新。","MyWubi 升级");
                    return 0;
                }
                if (new Version(Field(metadata, "version")) == new Version(Payload.Version)) return 0;
                return Run(updater, apply);
            }
            // An unregistered debug copy or personal data can share the default
            // parent. Never send a populated non-install directory to stock Setup.
            if (Occupied(root) && options.Root == null && !File.Exists(Path.Combine(root, "Update.exe")))
                root = Path.Combine(root, "installed");
            if (Occupied(root)) throw new IOException("目录中已有文件，无法识别为 MyWubi 安装目录：" + root);
            if (NeedsProvision(root)) {
                if (RequestProvision(root) != 0) throw new IOException("首次配置更新组件未完成。");
            } else {
                // A second Windows user installs the same machine-wide runtime.
                string staging = Path.Combine(Path.GetTempPath(),"MyWubi-" + Guid.NewGuid().ToString("N"));
                string staged = StagePackage(staging,payload);
                try {
                    if (Run(Publisher, new[] {"--apply", staged, Payload.Version}) != 0)
                        throw new IOException("无法启用已验证的引擎。");
                } finally { File.Delete(staged); Directory.Delete(Path.GetDirectoryName(staged)); Directory.Delete(staging); }
            }
            payload.Position = 0;
            flags.AddRange(new[] { "--installto", root, "--" });
            flags.AddRange(options.AppArgs);
            string temp = Path.Combine(Path.GetTempPath(), "MyWubi-" + Guid.NewGuid().ToString("N") + ".exe");
            try {
                using (var output = new FileStream(temp, FileMode.CreateNew, FileAccess.Write)) payload.CopyTo(output);
                return Run(temp, flags);
            } finally { File.Delete(temp); }
        }
    }

    static bool Occupied(string path)
    {
        return Directory.Exists(path) && Directory.EnumerateFileSystemEntries(path).Any();
    }

    static string Field(XElement element, string name)
    {
        return element.Elements().Single(e => e.Name.LocalName == name).Value;
    }

    static string StagePackage(string root, Stream payload)
    {
        string cache = Directory.CreateDirectory(Path.Combine(root, "packages")).FullName;
        string package = Path.Combine(cache, "MyWubi-" + Payload.Version + "-full.nupkg");
        if (File.Exists(package) && Matches(package)) return package;
        string part = Path.Combine(cache, Guid.NewGuid().ToString("N") + ".tmp");
        try {
            payload.Seek(-Payload.Length, SeekOrigin.End);
            using (var output = new FileStream(part, FileMode.CreateNew, FileAccess.Write)) payload.CopyTo(output);
            if (!Matches(part)) throw new InvalidDataException("安装包校验失败，请重新下载安装包。");
            if (File.Exists(package)) File.Replace(part, package, null);
            else File.Move(part, package);
            return package;
        } finally { File.Delete(part); }
    }

    static bool Matches(string path)
    {
        using (var input = File.OpenRead(path))
        using (var sha = SHA256.Create())
            return input.Length == Payload.Length && BitConverter.ToString(sha.ComputeHash(input)).Replace("-", "") == Payload.Sha256;
    }

    static bool ShellAvailable(string root)
    {
        foreach (string name in new[] {"settings.exe","skin_editor.exe"}) {
            var path = Path.Combine(root,"current",name);
            if (!File.Exists(path)) continue;
            try { using (File.Open(path, FileMode.Open,FileAccess.Write,FileShare.ReadWrite | FileShare.Delete)) {} }
            catch (IOException) { return false; }
        }
        return true;
    }
    static string Arguments(IEnumerable<string> args)
    {
        // Windows doubles backslashes before a literal quote or the closing quote.
        var quoted = args.Select(arg => "\"" + Regex.Replace(arg, @"(\\*)(""|$)",
            m => m.Groups[1].Value + m.Groups[1].Value + (m.Groups[2].Length == 0 ? "" : "\\\"")) + "\"");
        return string.Join(" ", quoted);
    }
    static int Run(string exe, IEnumerable<string> args)
    {
        using (var child = Process.Start(new ProcessStartInfo(exe, Arguments(args)) {
            UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = Path.GetTempPath()
        })) {
            child.WaitForExit();
            return child.ExitCode;
        }
    }
}
