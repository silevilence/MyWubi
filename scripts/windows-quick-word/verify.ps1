# Runs in the disposable, registered TSF test environment used by windows-expression-browser.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes,System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class PhraseKeys {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern void keybd_event(byte key,byte scan,uint flags,UIntPtr extra);
    public static void Chord(byte key,bool ctrl,bool shift){
        if(ctrl) keybd_event(17,0,0,UIntPtr.Zero);
        if(shift) keybd_event(16,0,0,UIntPtr.Zero);
        System.Threading.Thread.Sleep(90);
        keybd_event(key,0,0,UIntPtr.Zero); System.Threading.Thread.Sleep(90); keybd_event(key,0,2,UIntPtr.Zero);
        if(shift) keybd_event(16,0,2,UIntPtr.Zero);
        if(ctrl) keybd_event(17,0,2,UIntPtr.Zero);
    }
}
'@
function Until($test,$reason) {
    $end=(Get-Date).AddSeconds(45)
    do { if (& $test) { return }; Start-Sleep -Milliseconds 140 } while ((Get-Date) -lt $end)
    throw $reason
}
function Key($vk,$ctrl=$false,$shift=$false) { [PhraseKeys]::Chord($vk,$ctrl,$shift); Start-Sleep -Milliseconds 120 }
$root=[Windows.Automation.AutomationElement]::RootElement
function Named($name) {
    $root.FindAll('Children',[Windows.Automation.Condition]::TrueCondition) | Where-Object { $_.Current.Name -ceq $name } | Select-Object -First 1
}
function Field($id) { $win.FindAll('Descendants',[Windows.Automation.Condition]::TrueCondition) | Where-Object {$_.Current.AutomationId -ceq $id} | Select-Object -First 1 }
function FocusHost {
    [PhraseKeys]::SetForegroundWindow([IntPtr]$win.Current.NativeWindowHandle) | Out-Null
    $editor.SetFocus()
    Until {$editor.Current.HasKeyboardFocus} 'host did not regain focus'
}
function AssertHost($text,$selected) {
    $sel=$range.GetSelection()[0].GetText(-1)
    if($value.Current.Value -cne $text -or $sel -cne $selected){throw "host changed: [$($value.Current.Value)] selection [$sel]"}
}
function OpenPanel {
    Key 87 $true $true
    Until {$script:panel=Named '快速造词'; $null -ne $panel} 'TSF shortcut did not open the panel'
    Until {[PhraseKeys]::GetForegroundWindow() -eq [IntPtr]$panel.Current.NativeWindowHandle} 'panel did not obtain keyboard focus'
    Start-Sleep -Milliseconds 600
}
function Closed { Until {$null -eq (Named '快速造词')} 'panel stayed open' }
$checks='C:\Browser-Results\checks.txt'
try {
    Until {$script:win=Named 'MyWubi browser automation host'; $null -ne $win} 'missing TSF host'
    Until {
        $script:win=Named 'MyWubi browser automation host'
        if (!$win) { return $false }
        $script:editor=$win.FindFirst([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty,'Editor'))
        $null -ne $editor
    } 'editor control did not load'
    $value=$editor.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern)
    $range=$editor.GetCurrentPattern([Windows.Automation.TextPattern]::Pattern)
    (Field FocusEditor).GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    FocusHost
    Key 27
    Key 65; Key 65; Key 65; Key 65; Key 32
    $value.Current.Value | Set-Content C:\Browser-Results\initial-typing.txt -Encoding UTF8
    Key 27
    $value.SetValue('前甲乙后')
    $selection=$range.DocumentRange.FindText('甲乙',$false,$false)
    $selection.Select()
    Start-Sleep -Seconds 2
    AssertHost '前甲乙后' '甲乙'
    OpenPanel
    Key 8
    Key 27
    Closed
    FocusHost
    AssertHost '前甲乙后' '甲乙'
    'PASS cancel kept text and selection' | Add-Content $checks
    $selection.Select()
    OpenPanel
    # aabb is the recommendation. Change its last two letters inside the panel.
    Key 8; Key 8; Key 81
    $userFile='C:\Browser-App\tables\user.dict'
    if(Test-Path -LiteralPath $userFile){throw 'expected a fresh disposable user dictionary'}
    $blocked=New-Item -ItemType Directory -Path $userFile -ErrorAction Stop
    Key 13
    Start-Sleep -Milliseconds 500
    if(!(Named '快速造词')){throw 'failed write dismissed the draft'}
    AssertHost '前甲乙后' '甲乙'
    if($blocked.FullName -ne $userFile){throw 'unexpected test directory'}
    Remove-Item -LiteralPath $blocked.FullName -ErrorAction Stop
    Key 13
    Closed
    FocusHost
    AssertHost '前甲乙后' '甲乙'
    Get-Content 'C:\Browser-App\tables\user.dict' -Encoding UTF8 | Set-Content C:\Browser-Results\saved-dictionary.txt -Encoding UTF8
    $lines=@(Get-Content 'C:\Browser-App\tables\user.dict' -Encoding UTF8 | Where-Object { $_.StartsWith("aaq`t甲乙`t") })
    if($lines.Count -ne 1){throw 'saved pair did not match the TSF selection and edited recommendation'}
    'PASS saved selected word exactly once without committing into host' | Add-Content $checks
    OpenPanel
    $second=Start-Process powershell.exe -ArgumentList '-NoProfile -ExecutionPolicy RemoteSigned -STA -File C:\Browser-Source\scripts\second-host.ps1' -RedirectStandardError C:\Browser-Results\second-error.txt -WindowStyle Hidden -PassThru
    Until {
        $second.Refresh()
        if ($second.MainWindowHandle -eq [IntPtr]::Zero) { return $false }
        $script:other=[Windows.Automation.AutomationElement]::FromHandle($second.MainWindowHandle)
        $script:otherField=$other.FindFirst('Descendants',[Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::AutomationIdProperty,'SecondEditor'))
        $null -ne $otherField
    } 'second editor control did not load'
    [PhraseKeys]::SetForegroundWindow($second.MainWindowHandle) | Out-Null
    $otherField.SetFocus()
    AssertHost '前甲乙后' '甲乙'
    if($otherField.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -ne 'Other document'){throw 'second editor changed'}
    [PhraseKeys]::SetForegroundWindow([IntPtr]$panel.Current.NativeWindowHandle) | Out-Null
    Key 27
    Closed
    'PASS focus switch left both documents intact' | Add-Content $checks
    FocusHost
    $end=$range.DocumentRange
    $end.MoveEndpointByRange('Start',$end,'End'); $end.Select()
    Key 65; Key 65; Key 81; Key 32
    Until {$value.Current.Value -ceq '前甲乙后甲乙'} "new word did not commit: $($value.Current.Value)"
    AssertHost '前甲乙后甲乙' ''
    if(!$editor.Current.HasKeyboardFocus){throw 'editor lost focus after commit'}
    'PASS retyped code committed at original host caret' | Add-Content $checks
    OpenPanel
    [Windows.Forms.Clipboard]::SetText('手填验收')
    Key 86 $true
    Key 9
    Key 88; Key 89; Key 27
    Closed
    FocusHost
    AssertHost '前甲乙后甲乙' ''
    'PASS empty-selection paste and code editing stayed local' | Add-Content $checks
    'passed' | Set-Content C:\Browser-Results\passed.txt
} catch {
    $_ | Out-String | Set-Content C:\Browser-Results\failure.txt -Encoding UTF8
    Get-Process | Where-Object MainWindowTitle | Select-Object ProcessName,MainWindowTitle | Out-File C:\Browser-Results\windows.txt -Encoding UTF8
    if ($win) { $win.FindAll('Descendants',[Windows.Automation.Condition]::TrueCondition) | ForEach-Object { "$($_.Current.AutomationId) $($_.Current.Name)" } | Set-Content C:\Browser-Results\controls.txt }
    if ($value) { "body=[$($value.Current.Value)]" | Add-Content C:\Browser-Results\failure.txt }
    exit 1
} finally {
    if($second -and !$second.HasExited){ [void]$second.CloseMainWindow() }
}
