using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Reflection;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.ServiceProcess;
using System.Threading;
using Microsoft.Win32;

internal static partial class WindowsSetup
{
    const string RuntimeService = "MyWubiEngineUpdate";
    const string ClassKey = @"SOFTWARE\Classes\CLSID\{C9F2EAA4-0AB7-49C6-9F2C-8B8FA8D5FFD8}\InprocServer32";
    const string ProfileKey = @"SOFTWARE\Microsoft\CTF\TIP\{C9F2EAA4-0AB7-49C6-9F2C-8B8FA8D5FFD8}\LanguageProfile\0x00000804\{C9F2EAA4-0AB7-49C6-9F2C-8B8FA8D5FFD9}";
    static readonly string RuntimeRoot = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "MyWubi Runtime");
    static readonly string Entry = Path.Combine(RuntimeRoot, "entry");
    static string Publisher { get { return Path.Combine(Entry, "tip_publish.exe"); } }
    static readonly RegistryView[] Views = { RegistryView.Registry64, RegistryView.Registry32 };
    static string EngineName(RegistryView view) { return view == RegistryView.Registry64 ? "im_engine.dll" : "im_engine_x86.dll"; }
    static string EntryName(RegistryView view) { return view == RegistryView.Registry64 ? "tip_entry.dll" : "tip_entry_x86.dll"; }
    static bool Same(string first, string second) {
        return first != null && second != null && String.Equals(Path.GetFullPath(first), Path.GetFullPath(second), StringComparison.OrdinalIgnoreCase);
    }
    static string Registered(RegistryView view) {
        using (var machine = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, view))
        using (var key = machine.OpenSubKey(ClassKey))
            return key == null ? null : key.GetValue(null) as string;
    }
    static bool LegacyOwner(string install, RegistryView view) {
        return Same(Registered(view), Path.Combine(install, "current", EngineName(view)));
    }
    static bool NeedsProvision(string install) {
        return !File.Exists(Path.Combine(Entry, "baseline-version")) || !File.Exists(Publisher) ||
            Views.Any(view => LegacyOwner(install, view));
    }

    // This is the only elevation. The executable and every privileged output
    // byte come from the user-approved setup's embedded package.
    static int RequestProvision(string install) {
        var info = new ProcessStartInfo(Assembly.GetExecutingAssembly().Location,
            "--provision-runtime \"" + install.TrimEnd('\\') + "\"") { UseShellExecute = true, Verb = "runas" };
        using (var process = Process.Start(info)) { process.WaitForExit(); return process.ExitCode; }
    }
    static void CheckDirectory(string path) {
        Directory.CreateDirectory(path);
        if ((File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0)
            throw new IOException("运行时目录不能是重解析点：" + path);
    }
    static void GrantDirectory(string path, SecurityIdentifier sid, FileSystemRights rights) {
        var acl = Directory.GetAccessControl(path);
        acl.SetAccessRule(new FileSystemAccessRule(sid, rights, InheritanceFlags.ContainerInherit | InheritanceFlags.ObjectInherit,
            PropagationFlags.None, AccessControlType.Allow));
        Directory.SetAccessControl(path, acl);
    }
    static void Tool(string exe, params string[] args) {
        if (Run(Path.Combine(Environment.SystemDirectory, exe), args) != 0)
            throw new IOException("无法配置 MyWubi 更新组件：" + exe + " " + args[0]);
    }
    static void ConfigurePublisher() {
        string account = @"NT SERVICE\" + RuntimeService;
        using (var service = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Services\" + RuntimeService)) {
            if (service == null) {
                Tool("sc.exe", "create", RuntimeService, "binPath=", "\"" + Publisher + "\"", "start=", "demand", "obj=", account);
            } else if (!Same((service.GetValue("ImagePath") as string ?? "").Trim('"'), Publisher) ||
                !String.Equals(service.GetValue("ObjectName") as string, account, StringComparison.OrdinalIgnoreCase)) {
                throw new IOException("同名服务已指向其他程序。");
            }
        }
        // Interactive users may start and query this fixed importer only.
        Tool("sc.exe", "sdset", RuntimeService, "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;LCRP;;;IU)");
        string versions = Path.Combine(RuntimeRoot, "versions");
        CheckDirectory(versions);
        var serviceSid = (SecurityIdentifier)new NTAccount(account).Translate(typeof(SecurityIdentifier));
        GrantDirectory(versions, serviceSid, FileSystemRights.Modify);
        var users = new SecurityIdentifier(WellKnownSidType.InteractiveSid, null);
        var inbox = Path.Combine(RuntimeRoot, "inbox");
        foreach (string name in new[] { "client.lock", "inbox" })
            using (File.Open(Path.Combine(RuntimeRoot, name), FileMode.OpenOrCreate, FileAccess.Read, FileShare.Read)) {}
        var acl = File.GetAccessControl(inbox);
        acl.SetAccessRule(new FileSystemAccessRule(users, FileSystemRights.WriteData | FileSystemRights.Read, AccessControlType.Allow));
        File.SetAccessControl(inbox, acl);
    }

    static ZipArchive EmbeddedPackage() {
        var bytes = new MemoryStream();
        try {
            using (var input = Assembly.GetExecutingAssembly().GetManifestResourceStream("VelopackSetup")) {
                input.Seek(-Payload.Length, SeekOrigin.End);
                input.CopyTo(bytes);
            }
            bytes.Position = 0;
            using (var hash = SHA256.Create())
                if (BitConverter.ToString(hash.ComputeHash(bytes)).Replace("-", "") != Payload.Sha256)
                    throw new InvalidDataException("内置安装包校验失败。");
            bytes.Position = 0;
            return new ZipArchive(bytes, ZipArchiveMode.Read);
        } catch { bytes.Dispose(); throw; }
    }
    static Stream Member(ZipArchive package, string name) {
        var entry = package.GetEntry("lib/app/" + name);
        if (entry == null) throw new InvalidDataException("安装包缺少 " + name);
        return entry.Open();
    }
    static byte[] Bytes(ZipArchive package, string name) {
        using (var file = Member(package,name))
        using (var output = new MemoryStream()) { file.CopyTo(output); return output.ToArray(); }
    }
    static void PrepareEntry(ZipArchive package) {
        bool established = File.Exists(Path.Combine(Entry, "baseline-version"));
        foreach (string name in new[] { "tip-engine.pub", "tip_publish.exe", "tip_entry.dll", "tip_entry_x86.dll" }) {
            string dest = Path.Combine(Entry, name);
            // After checking the existing trust key, Setup can restore a missing
            // publisher from its own embedded package.
            if (established && (name != "tip_publish.exe" || File.Exists(dest))) {
                if (!File.Exists(dest) || (name == "tip-engine.pub" && !Bytes(package, name).SequenceEqual(File.ReadAllBytes(dest))))
                    throw new IOException("安装包的发布身份与本机已信任的 MyWubi 不一致，或固定入口缺失。");
                continue;
            }
            string temp = Path.Combine(Entry, Guid.NewGuid().ToString("N"));
            try {
                using (var output = new FileStream(temp, FileMode.CreateNew, FileAccess.Write))
                using (var source = Member(package, name)) { source.CopyTo(output); output.Flush(true); }
                if (File.Exists(dest)) File.Replace(temp, dest, null); else File.Move(temp, dest);
            } finally { File.Delete(temp); }
        }
    }
    static void ImportInitial(ZipArchive package) {
        using (var gate = File.Open(Path.Combine(RuntimeRoot,"client.lock"),FileMode.Open,FileAccess.Read,FileShare.None)) {
            string path = Path.Combine(Entry,"initial-request");
            try {
            using (var output = new BinaryWriter(File.Open(path,FileMode.Create,FileAccess.Write,FileShare.None))) {
                byte[] header = Bytes(package,"tip-engine.json");
                output.Write(header.Length); output.Write(header); output.Write(Bytes(package,"tip-engine.sig"));
                foreach (string name in new[] { "im_engine.dll","im_engine_x86.dll","settings.exe" })
                    using (var input = Member(package, name)) input.CopyTo(output.BaseStream);
            }
            if (Run(Publisher,new[] {"--bootstrap"}) != 0 || File.ReadAllText(Path.Combine(RuntimeRoot,"versions","active-version")).Trim() != Payload.Version)
                throw new IOException("新引擎尚未启用。");
            } finally { File.Delete(path); }
        }
    }
    static void MigrateProfiles(string install) {
        // An interrupted migration can resume per view. Never re-enable a
        // disabled profile or take over a developer/portable registration.
        foreach (var view in Views) {
            string current = Registered(view);
            if (current != null && !LegacyOwner(install,view) && !Same(current, Path.Combine(Entry,EntryName(view)))) {
                if (Views.Any(v => LegacyOwner(install,v))) throw new IOException("两个架构的输入法注册属于不同的安装副本。");
                return;
            }
        }
        foreach (var view in Views) {
            if (!LegacyOwner(install,view)) continue;
            string next = Path.Combine(Entry,EntryName(view));
            using (var machine = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, view))
            using (var key = machine.OpenSubKey(ClassKey,true))
            using (var profile = machine.OpenSubKey(ProfileKey,true)) {
                if (profile != null) profile.SetValue("IconFile",next,RegistryValueKind.String);
                key.SetValue(null,next,RegistryValueKind.String);
            }
        }
    }
    static int ProvisionRuntime(string install) {
        if (!new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator))
            throw new UnauthorizedAccessException("初次配置输入法需要管理员确认。");
        CheckDirectory(RuntimeRoot);
        foreach (string sid in new[] {"S-1-15-2-1","S-1-15-2-2"})
            GrantDirectory(RuntimeRoot,new SecurityIdentifier(sid),FileSystemRights.ReadAndExecute);
        CheckDirectory(Entry);
        using (var package = EmbeddedPackage()) {
            PrepareEntry(package);
            ConfigurePublisher();
            ImportInitial(package);
        }
        string baseline = Path.Combine(Entry, "baseline-version");
        if (!File.Exists(baseline)) File.WriteAllText(baseline,Payload.Version);
        MigrateProfiles(install);
        return 0;
    }
}
