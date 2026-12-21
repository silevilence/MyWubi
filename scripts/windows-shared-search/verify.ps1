param([int]$Run = 1, [ValidateSet('debug','installed','both')][string]$Mode = 'both')
$ErrorActionPreference = 'Stop'
$out = 'C:\Browser-Results'
if ($env:USERNAME -ne 'WDAGUtilityAccount' -or $PSScriptRoot -ne 'C:\Search-Test' -or !(Test-Path $out)) {
    throw 'Windows Sandbox guest only'
}
function Record($message) {
    "$(Get-Date -Format HH:mm:ss.fff) $message" | Out-File "$out\trace.txt" -Encoding utf8 -Append
}
function Wait-Check($condition, $failure) {
    $end = (Get-Date).AddSeconds(12)
    do {
        if (& $condition) { return }
        Start-Sleep -Milliseconds 120
    } while ((Get-Date) -lt $end)
    throw $failure
}
function Press($key) { [BrowserAutomation]::Key($key); Start-Sleep -Milliseconds 200 }
function Focused { [Windows.Automation.AutomationElement]::FocusedElement }
function Clear-Field { [BrowserAutomation]::CtrlA(); Press 8 }
function Read-Text($element) {
    $pattern = $element.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern)
    $pattern.DocumentRange.GetText(-1).TrimEnd([char]13,[char]10)
}
function Check-Text($id,$expected) {
    $field = Focused
    $value = Read-Text $field
    $pattern = $field.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern)
    $range = $pattern.GetSelection()[0]
    $length = $range.GetText(-1).Length
    $remaining = $range.CompareEndpoints('Start',$pattern.DocumentRange,'End')
    Record "$id value=[$value] focus=$($field.Current.HasKeyboardFocus) selected=$length remaining=$remaining"
    if ($field.Current.AutomationId -ne $id -or !$field.Current.HasKeyboardFocus -or $value -cne $expected -or
        $length -ne 0 -or ($remaining -ne 0 -and $id -eq 'SearchTextBox')) { throw "Unexpected $id edit" }
}
function Check-Private {
    foreach ($file in 'config.toml','tables\main.dict','tables\user.dict') {
        $rules = (Get-Acl -LiteralPath "$data\$file").GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])
        $rules | Format-Table IdentityReference,FileSystemRights,AccessControlType | Out-File "$out\$tag-acl.txt" -Append
        if ($rules | Where-Object { $_.AccessControlType -eq 'Allow' -and $_.IdentityReference.Value -like 'S-1-15-*' -and ($_.FileSystemRights.value__ -band 1) }) {
            throw "File readable by a package $file"
        }
    }
    Record "$tag config, main and user tables private"
}
function Open-Search([switch]$Cold) {
    if ($Cold) {
        Press 27
        Get-Process SearchHost -ErrorAction SilentlyContinue | Stop-Process -ErrorAction SilentlyContinue
        Start-Sleep -Seconds 2
    }
    [SearchProbe]::WindowsKey(83)
    Start-Sleep -Milliseconds 900
    Wait-Check { try { (Focused).Current.AutomationId -eq 'SearchTextBox' } catch [ComponentModel.Win32Exception] { $false } } 'No SearchTextBox'
    Start-Sleep -Milliseconds 800
    $search = Get-Process SearchHost | Select-Object -First 1
    Wait-Check { $search.Refresh(); $search.Modules.FileName -contains "$app\im_engine.dll" } 'Unexpected SearchHost DLL'
    Record "$tag SearchHost=$($search.Id) DLL=$app"
    $search.Id
}
function Check-Peer($client,$access) {
    $line = "engine=$($engine.Id) client=$client access=$access"
    Wait-Check { (Test-Path $log) -and (Select-String -SimpleMatch $line -Quiet -LiteralPath $log) } "Missing $line"
    Record $line
}
function Check-Candidates($owner,$first) {
    Wait-Check { [SearchProbe]::Owner([BrowserAutomation]::Palette()) -eq $owner } "No candidates from $owner"
    $names = [BrowserAutomation]::Names([BrowserAutomation]::Snapshot())
    Record "owner=$owner choices=$($names -join '|')"
    if (!$names[0].StartsWith($first)) { throw "Expected first candidate $first" }
}
function Submit-Search($word, $keys = @(65,66)) {
    Clear-Field
    foreach ($key in $keys) { Press $key }
    Check-Candidates $searchId $word
    Press 32
    Check-Text SearchTextBox $word
}
function Start-Backend {
    $process = Start-Process "$app\settings.exe" -ArgumentList '--input-engine' -PassThru -WindowStyle Hidden
    Wait-Check { (Test-Path $log) -and (Select-String -SimpleMatch "ready pid=$($process.Id) " -Quiet -LiteralPath $log) } 'Engine unavailable'
    $process
}
function Start-Editor {
    Press 27
    Press 27
    [SearchProbe]::WindowsKey(68)
    Start-Sleep -Milliseconds 400
    $script:editorProcess = Start-Process powershell.exe -ArgumentList '-NoProfile -STA -File C:\Search-Test\host.ps1' -WindowStyle Hidden -PassThru
    Wait-Check { $editorProcess.Refresh(); $editorProcess.MainWindowHandle -ne 0 } 'No WPF window'
    $hwnd = $editorProcess.MainWindowHandle
    [SearchProbe]::ShowWindow($hwnd,9) | Out-Null
    [BrowserAutomation]::SetForegroundWindow($hwnd) | Out-Null
    $window = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
    $field = $window.FindFirst([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty,'Editor'))
    $bounds = $field.Current.BoundingRectangle
    [SearchProbe]::Click($bounds.X+30,$bounds.Y+25)
    $field.SetFocus()
    $button = $window.FindFirst([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty,'FocusEditor'))
    $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    Wait-Check { (Focused).Current.AutomationId -eq 'Editor' } 'WPF focus'
    Check-Peer $editorProcess.Id Desktop
    Start-Sleep -Milliseconds 500
}
function Install-Case {
    [void][IO.Directory]::CreateDirectory("$data\tables")
    [void][IO.Directory]::CreateDirectory("$runtime\entry")
    [void][IO.Directory]::CreateDirectory($app)
    if (!(Test-Path "$runtime\entry\tip_entry.dll")) {
        Copy-Item "$PSScriptRoot\tip_entry*.dll" -Destination "$runtime\entry"
    }
    Copy-Item "$PSScriptRoot\im_engine*.dll" -Destination $app
    [IO.File]::WriteAllText("$app\lease",'')
    [IO.File]::WriteAllText("$runtime\entry\baseline-version",$version)
    [IO.File]::WriteAllText("$runtime\versions\active-version",$version)
    if ($case -eq 'debug') { [IO.File]::WriteAllText("$runtime\entry\profile-name",$tag) }
    [IO.File]::WriteAllText("$data\config.toml",@'
[basic]
auto_commit_unique = false
[dictionary]
system_table = "tables/main.dict"
user_table = "tables/user.dict"
enable_user_dict = true
[frequency]
record = true
rank = true
algorithm = "bayesian"
'@)
    [IO.File]::WriteAllText("$data\tables\main.dict","ab|系统词|10!ab|调序词|8!".Replace('|',[char]9).Replace('!',[char]10))
    [IO.File]::WriteAllText("$data\tables\user.dict","xy|$privateWord|10!".Replace('|',[char]9).Replace('!',[char]10))
    Check-Private
    $reg = Start-Process "$env:SystemRoot\System32\regsvr32.exe" -ArgumentList ('/s "'+$runtime+'\entry\tip_entry.dll"') -Wait -PassThru -WindowStyle Hidden
    if ($reg.ExitCode) { throw "Registration exit $($reg.ExitCode)" }
    $tip = '0804:{C9F2EAA4-0AB7-49C6-9F2C-8B8FA8D5FFD8}{C9F2EAA4-0AB7-49C6-9F2C-8B8FA8D5FFD9}'
    $languages = New-WinUserLanguageList zh-CN
    $languages[0].InputMethodTips.Clear()
    $languages[0].InputMethodTips.Add($tip)
    $languages.Add('en-US')
    Set-WinUserLanguageList $languages -Force
    Set-WinDefaultInputMethodOverride -InputTip $tip
    Start-Process "$env:SystemRoot\System32\ctfmon.exe" -WindowStyle Hidden
}

try {
    Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes,Accessibility,System.Drawing
    Add-Type -Path "$PSScriptRoot\interop.cs" -ReferencedAssemblies Accessibility,System.Drawing
    Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class SearchProbe {
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x,int y);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags,uint x,uint y,uint data,UIntPtr extra);
    public static void Click(int x,int y) {
        SetCursorPos(x,y);
        mouse_event(2,0,0,0,UIntPtr.Zero);
        mouse_event(4,0,0,0,UIntPtr.Zero);
    }
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr w,int cmd);
    [DllImport("user32.dll")] static extern void keybd_event(byte k,byte scan,uint flags,UIntPtr extra);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr w,out uint pid);
    public static uint Owner(IntPtr w) {
        uint pid;
        return w!=IntPtr.Zero && GetWindowThreadProcessId(w,out pid)!=0 ? pid : 0;
    }
    public static void WindowsKey(byte key) {
        keybd_event(91,0,0,UIntPtr.Zero);
        keybd_event(key,0,0,UIntPtr.Zero);
        keybd_event(key,0,2,UIntPtr.Zero);
        keybd_event(91,0,2,UIntPtr.Zero);
    }
}
'@
    $env:RUST_LOG = 'debug'
    foreach ($case in 'debug','installed') {
        if ($Mode -ne 'both' -and $Mode -ne $case) { continue }
        $tag = "we78-$case-$Run"
        $version = "0.17.$($Run+4)"
        if ($case -eq 'debug') {
            $runtime = "$env:ProgramFiles\MyWubi Debug Runtime"
            $data = "$env:LOCALAPPDATA\MyWubi\test-builds\$tag"
            $log = "$data\log\im_engine.log"
            $privateWord = '调试私词'
        } else {
            $runtime = "$env:ProgramFiles\MyWubi Runtime"
            $data = "$env:APPDATA\MyWubi"
            $log = "$env:LOCALAPPDATA\MyWubi\log\im_engine.log"
            $privateWord = '安装私词'
        }
        $app = "$runtime\versions\$version"
        $engine = $editorProcess = $null
        try {
            Record "Begin $tag"
            Install-Case
            $searchId = Open-Search -Cold
            Clear-Field
            Press 65
            Press 66
            Check-Text SearchTextBox ab
            if ([BrowserAutomation]::Palette() -ne [IntPtr]::Zero) { throw 'Candidates without backend' }
            Clear-Field
            # Keep the original SearchHost alive beyond the old connection deadline.
            Start-Sleep -Seconds 16
            Copy-Item "$PSScriptRoot\settings.exe" -Destination $app
            $engine = Start-Backend
            Check-Peer $searchId AppContainer
            Submit-Search 系统词
            Submit-Search $privateWord @(88,89)
            Clear-Field
            Press 88
            Press 89
            Check-Candidates $searchId $privateWord
            Start-Editor
            $editor = Focused
            Press 65
            Press 66
            Check-Candidates $editorProcess.Id 系统词
            $snap = [BrowserAutomation]::Snapshot()
            [BrowserAutomation]::RightClick($snap,[BrowserAutomation]::Find($snap,'调序词'))
            Wait-Check { try { [BrowserAutomation]::Find([BrowserAutomation]::Snapshot(),'移到第 1 位') -gt 0 } catch { $false } } 'No rank menu'
            $snap = [BrowserAutomation]::Snapshot()
            [BrowserAutomation]::Click($snap,[BrowserAutomation]::Find($snap,'移到第 1 位'))
            Wait-Check { try { [BrowserAutomation]::Names([BrowserAutomation]::Snapshot())[0].StartsWith('调序词') } catch { $false } } 'Rank unchanged'
            Press 32
            Check-Text Editor 调序词
            Check-Private
            if ((Open-Search) -ne $searchId) { throw 'SearchHost unexpectedly changed' }
            Submit-Search 调序词
            if ((Read-Text $editor) -cne '调序词') { throw 'Editor changed from Search' }
            $searchId = Open-Search -Cold
            Check-Peer $searchId AppContainer
            Submit-Search 调序词
            Submit-Search $privateWord @(88,89)

            # Leave one committed word and interrupt the next preedit.
            Press 65
            Press 66
            Check-Candidates $searchId 调序词
            $old = $engine.Id
            Stop-Process -Id $old -ErrorAction Stop
            $engine.WaitForExit()
            Press 35
            Wait-Check { [BrowserAutomation]::Palette() -eq [IntPtr]::Zero } 'Stale candidates'
            Record "Interrupted engine=$old text=[$(Read-Text (Focused))]"
            $engine = Start-Backend
            if ($engine.Id -eq $old) { throw 'Engine PID did not change' }
            Check-Peer $searchId AppContainer
            Press 65
            Press 66
            Check-Candidates $searchId 调序词
            Press 32
            Check-Text SearchTextBox ($privateWord+'调序词')
            Check-Private
            Record "PASS $tag"
        } finally {
            if (Test-Path $log) { Copy-Item $log "$out\$tag-engine.log" }
            foreach ($process in $editorProcess,$engine) {
                if ($process -and !$process.HasExited) { Stop-Process -Id $process.Id -ErrorAction SilentlyContinue }
            }
        }
    }
    Record "SUCCESS run=$Run mode=$Mode"
} catch {
    Record ($_ | Out-String)
    try {
        (Focused).Current | Format-List * | Out-File "$out\focus-$Run.txt" -Encoding utf8
        Get-ChildItem "$env:LOCALAPPDATA\Packages\MicrosoftWindows.Client.CBS_*\AC" -Recurse -Filter im_engine.log -ErrorAction SilentlyContinue |
            ForEach-Object { Get-Content $_.FullName -Tail 60 | Out-File "$out\client-$Run.txt" -Append -Encoding utf8 }
    } catch { Record $_ }
    exit 1
}
