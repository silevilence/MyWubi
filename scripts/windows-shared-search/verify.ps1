param([int]$Run = 1, [ValidateSet('debug','installed','both')][string]$Mode = 'both')
$ErrorActionPreference = 'Stop'
$out = 'C:\Browser-Results'
if ($env:USERNAME -ne 'WDAGUtilityAccount' -or $PSScriptRoot -ne 'C:\Search-Test' -or !(Test-Path $out)) {
    throw 'Windows Sandbox guest only'
}
function Record($message) {
    "$(Get-Date -Format HH:mm:ss.fff) $message" | Out-File "$out\trace.txt" -Encoding utf8 -Append
}
function Wait-Check($condition, $failure, [int]$seconds = 12) {
    $end = (Get-Date).AddSeconds($seconds)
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
function Set-Skin([bool]$bamboo) {
    $skin = if ($bamboo) {
@'
[skins.windows]
mode = "light"
use_skin_metrics = true
[skins.windows.selection]
id = "mywubi.bamboo.windows"
version = "1"
component = "jade"
[skins.windows.overrides]
layout = "vertical"
font_size = 19
background = "#FF0088"
selected_background = "#00EE88"
'@
    } else {
@'
[skins.windows]
preset = "plain"
mode = "dark"
[skins.windows.overrides]
layout = "horizontal"
background = "#183558"
'@
    }
    [IO.File]::WriteAllText("$data\config.toml", $baseConfig + [Environment]::NewLine + $skin)
}
function Check-Skin($owner,$label,[bool]$bamboo) {
    $path = "$out\$tag-$label.png"
    Wait-Check {
        if ([SearchProbe]::Owner([BrowserAutomation]::Palette()) -ne $owner) { return $false }
        [BrowserAutomation]::Capture($path)
        [SearchProbe]::Matches($path, $bamboo)
    } "Wrong candidate colors, background or layout $label"
    Record "$tag skin=$label owner=$owner bamboo=$bamboo pixels and candidate positions verified"
}
function Check-Private {
    foreach ($file in 'config.toml','tables\main.dict','tables\user.dict',"skins\$skinName") {
        $rules = (Get-Acl -LiteralPath "$data\$file").GetAccessRules($true,$true,[Security.Principal.SecurityIdentifier])
        $rules | Format-Table IdentityReference,FileSystemRights,AccessControlType | Out-File "$out\$tag-acl.txt" -Append
        if ($rules | Where-Object { $_.AccessControlType -eq 'Allow' -and $_.IdentityReference.Value -like 'S-1-15-*' -and ($_.FileSystemRights.value__ -band 1) }) {
            throw "File readable by a package $file"
        }
    }
    Record "$tag config, skin, main and user tables private"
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
    $script:editorProcess = Start-Process powershell.exe -ArgumentList '-NoProfile -STA -ExecutionPolicy RemoteSigned -File C:\Search-Test\host.ps1' -WindowStyle Hidden -PassThru -RedirectStandardError "$out\$tag-editor-error.txt"
    Wait-Check {
        $editorProcess.Refresh()
        if ($editorProcess.HasExited) { throw "WPF exited with $($editorProcess.ExitCode)" }
        # A native handle may become visible before WPF has loaded its controls.
        $editorProcess.MainWindowHandle -ne 0 -and (Test-Path "$out\host-pid.txt") -and
            (Get-Content "$out\host-pid.txt" -ErrorAction SilentlyContinue -First 1) -eq $editorProcess.Id
    } 'No WPF window' 30
    $hwnd = $editorProcess.MainWindowHandle
    [SearchProbe]::ShowWindow($hwnd,9) | Out-Null
    [BrowserAutomation]::SetForegroundWindow($hwnd) | Out-Null
    $window = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
    $conditionEditor = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty,'Editor')
    Wait-Check { $null -ne $window.FindFirst([Windows.Automation.TreeScope]::Descendants,$conditionEditor) } 'Missing WPF editor'
    $field = $window.FindFirst([Windows.Automation.TreeScope]::Descendants,$conditionEditor)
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
    [void][IO.Directory]::CreateDirectory("$data\skins")
    Copy-Item -LiteralPath "$PSScriptRoot\bamboo-windows.mywubi-skin" -Destination "$data\skins\$skinName"
    $script:baseConfig = @'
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
'@
    Set-Skin $false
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
    $interop = [IO.File]::ReadAllText("$PSScriptRoot\interop.cs")
    $probe = @'
public static class SearchProbe {
    public static bool Matches(string path, bool bamboo) {
        var choices=BrowserAutomation.Snapshot().Value;
        int x1,y1,x2,y2,w,h;
        choices.accLocation(out x1,out y1,out w,out h,1);
        choices.accLocation(out x2,out y2,out w,out h,2);
        if (bamboo ? y2<=y1 : (y2!=y1 || x2<=x1)) return false;
        int paper=0,selected=0,plain=0;
        using (var bitmap=new System.Drawing.Bitmap(path)) {
            for (int y=0;y<bitmap.Height;y+=2) for (int x=0;x<bitmap.Width;x+=2) {
                var c=bitmap.GetPixel(x,y);
                // The real bamboo texture at 48% over #FF0088 produces pink.
                // Neither the solid override nor the stock theme can match.
                if (c.R>=240 && c.G>=104 && c.G<=122 && c.B>=170 && c.B<=190) paper++;
                if (c.R==0 && c.G==238 && c.B==136) selected++;
                if (c.R==24 && c.G==53 && c.B==88) plain++;
            }
        }
        return bamboo ? paper>100 && selected>10 : plain>100 && paper==0;
    }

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
    Add-Type -ReferencedAssemblies Accessibility,System.Drawing -TypeDefinition ($interop + [Environment]::NewLine + $probe)
    $skinName = 'mywubi.bamboo.windows@1.mywubi-skin'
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
            Clear-Field
            Press 65
            Press 66
            Check-Candidates $searchId 系统词
            Check-Skin $searchId search-dark $false
            Set-Skin $true
            Check-Skin $searchId search-paper $true
            $loaded = "[skin] loaded pid=$($engine.Id) package=mywubi.bamboo.windows@1 component=jade"
            Wait-Check { Select-String -LiteralPath $log -SimpleMatch $loaded -Quiet } 'Wrong skin loader'
            # Damage the active package. The visible preedit must keep its entire last good skin.
            $errorsBefore = @(Select-String -LiteralPath $log -Encoding UTF8 -SimpleMatch '保留上次可用皮肤').Count
            [IO.File]::WriteAllText("$data\skins\$skinName",'invalid')
            Wait-Check { @(Select-String -LiteralPath $log -Encoding UTF8 -SimpleMatch '保留上次可用皮肤').Count -gt $errorsBefore } 'No failed reload'
            Check-Skin $searchId search-retained $true
            Copy-Item -LiteralPath "$PSScriptRoot\bamboo-windows.mywubi-skin" -Destination "$data\skins\$skinName"
            Press 32
            Check-Text SearchTextBox 系统词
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
            Check-Skin $editorProcess.Id editor-paper $true
            Set-Skin $false
            Check-Skin $editorProcess.Id editor-dark $false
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
            Check-Skin $searchId search-reopened $false
            $old = $engine.Id
            Stop-Process -Id $old -ErrorAction Stop
            $engine.WaitForExit()
            Press 35
            Wait-Check { [BrowserAutomation]::Palette() -eq [IntPtr]::Zero } 'Stale candidates'
            Record "Interrupted engine=$old text=[$(Read-Text (Focused))]"
            Set-Skin $true
            $engine = Start-Backend
            if ($engine.Id -eq $old) { throw 'Engine PID did not change' }
            Check-Peer $searchId AppContainer
            Press 65
            Press 66
            Check-Candidates $searchId 调序词
            Check-Skin $searchId search-reconnected $true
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
