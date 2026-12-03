# Run in a disposable interactive Windows account with a portable test build.
# The fixture maps 'a' to the word passed below and enables the user dictionary.
param([Parameter(Mandatory=$true)][string]$Directory,[string]$FirstWord='工')
$ErrorActionPreference='Stop'
Add-Type -Path "$PSScriptRoot\TrayProbe.cs"
function Until($test,$description) {
    $end=(Get-Date).AddSeconds(45)
    do {if(& $test){return};Start-Sleep -Milliseconds 100}while((Get-Date) -lt $end)
    throw $description
}
function Menu($label) {
    [TrayProbe]::OpenMenu($window)
    Until { [TrayProbe]::ClickItem($helper.Id,$label) } "Missing tray command $label"
    Write-Output "Selected $label"
}
function WriteFrame($frame) {
    $data=[Text.Encoding]::UTF8.GetBytes(($frame|ConvertTo-Json -Compress -Depth 16))
    $length=[BitConverter]::GetBytes($data.Length)
    $pipe.Write($length,0,4);$pipe.Write($data,0,$data.Length);$pipe.Flush()
}
function ReadFrame {
    $len=$reader.ReadInt32()
    if($len -lt 1 -or $len -gt 4MB){throw "Unexpected frame size $len"}
    [Text.Encoding]::UTF8.GetString($reader.ReadBytes($len))|ConvertFrom-Json
}
function Press($event,$operation) {
    WriteFrame @{Command=@{Key=@(1,$event,$null)}}
    $edit=(ReadFrame).Edit
    if(!$edit -or !$edit[0].PSObject.Properties[$operation]){throw "Missing $operation"}
    WriteFrame @{Edited=@{Ok=$null}}
    if(!(ReadFrame).Done.handled){throw "Unconsumed $operation"}
    $edit[0].$operation
}
$exe=(Resolve-Path "$Directory\settings.exe").Path
$run='HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$name='MyWubi'
$prior=(Get-ItemProperty $run -Name $name -ErrorAction SilentlyContinue).$name
if($prior){throw "Use an isolated test account without a MyWubi login entry"}
$engineLog="$Directory\log\im_engine.log"
$helper=$null;$ui=$null;$pipe=$null
try {
    $restartCount=@(Select-String -LiteralPath $engineLog -SimpleMatch 'engine restarted' -ErrorAction SilentlyContinue).Count
    $auxBefore=@(Select-String -LiteralPath $engineLog -SimpleMatch 'auxiliary loading finished' -ErrorAction SilentlyContinue).Count
    & $exe --start-input-engine
    $hash=[Security.Cryptography.SHA256]::Create()
    try {$bytes=$hash.ComputeHash([Text.Encoding]::UTF8.GetBytes(('\\?\'+$exe).ToLowerInvariant()))}
    finally {$hash.Dispose()}
    $suffix=[BitConverter]::ToUInt64($bytes,0).ToString('x16')
    Until { $script:pipes=@([IO.Directory]::GetFiles('\\.\pipe\')|Where-Object {$_ -like "*MyWubi-Input-v1*-$suffix"}); $pipes.Count -gt 0 } "Engine pipe did not appear"
    if($pipes.Count -ne 1){throw "Expected one engine pipe ending in $suffix; found $($pipes -join ',')"}
    $pipe=[IO.Pipes.NamedPipeClientStream]::new('.',($pipes[0] -split '\\')[-1],[IO.Pipes.PipeDirection]::InOut)
    $pipe.Connect(3000);$reader=[IO.BinaryReader]::new($pipe)
    if(!(ReadFrame).Done.config){throw 'Missing initial engine config'}
    if((Press @{Char='a'} 'CompositionUpdate').spelling -ne 'a' -or (Press 'Space' 'CommitAndReplace').text -cne $FirstWord){throw 'Main table did not serve the first input'}
    $auxReady=@(Select-String -LiteralPath $engineLog -SimpleMatch 'auxiliary loading finished' -ErrorAction SilentlyContinue).Count -gt $auxBefore
    Write-Output "First main-table commit [$FirstWord]; auxiliary loading already finished=$auxReady"
    function Engines { @(Get-CimInstance Win32_Process -Filter "Name='settings.exe'"|Where-Object {$_.ExecutablePath -eq $exe -and $_.CommandLine -like '*--input-engine*'}) }
    $helper=Get-Process -Id (Engines).ProcessId
    Until {
        $script:window=[TrayProbe]::FindOwnedWindow($helper.Id,'MyWubi.InputEngine.Tray','MyWubi 输入引擎')
        $window -ne [IntPtr]::Zero -and [TrayProbe]::HasIcon($window)
    } 'Notification icon did not appear'
    & $exe --start-input-engine
    Until { @(Engines).Count -eq 1 -and (Engines).ProcessId -eq $helper.Id } 'Duplicate engine'
    Menu '登录时启动'
    Until { (Get-ItemProperty $run -Name $name -EA SilentlyContinue).$name -eq ('"'+$exe+'" --start-input-engine') } 'Wrong logon command'
    Menu '登录时启动'
    Until { !(Get-ItemProperty $run -Name $name -EA SilentlyContinue).$name } 'Cannot disable logon'
    Until { (Test-Path $engineLog) -and (Select-String -LiteralPath $engineLog -SimpleMatch 'auxiliary loading finished' -Quiet) } 'Auxiliary resources did not load automatically'
    if((Press @{Char='a'} 'CompositionUpdate').spelling -ne 'a'){throw 'Missing preedit'}
    Menu '重启引擎'
    Until { @(Select-String -LiteralPath $engineLog -SimpleMatch 'engine restarted').Count -gt $restartCount } 'Restart failed'
    WriteFrame @{Command='Reload'}
    if(!(ReadFrame).Done){throw 'Restart discarded the preedit'}
    if((Press 'Space' 'CommitAndReplace').text -cne $FirstWord){throw 'Pending word lost'}
    # Prediction-enabled fixtures can still have a visible next-word suggestion.
    # Dismissing it is a safe boundary, just like finishing the composition.
    WriteFrame @{Command='ClearPrediction'}
    $next=(ReadFrame).Done
    if(!$next.config){
        WriteFrame @{Command='Recover'}
        $next=(ReadFrame).Done
    }
    if(!$next.config){throw "Session did not adopt the fresh engine: $($next.state|ConvertTo-Json -Compress)"}
    $pipe.Dispose();$pipe=$null
    Menu '打开设置'
    Until {
        $script:ui=Get-Process settings -EA SilentlyContinue|Where-Object {$_.Path -eq $exe -and $_.MainWindowTitle -like 'MyWubi 设置*'}|Select-Object -First 1
        $null -ne $ui
    } 'Settings window did not open'
    Menu '快速造词'
    Start-Sleep -Seconds 2
    $ui.Refresh()
    if($ui.HasExited -or @((Get-Process settings)|Where-Object {$_.MainWindowTitle -like 'MyWubi 设置*'}).Count -ne 1){throw 'Settings window was duplicated'}
    # Close out the form through its keyboard path and verify the actual dictionary.
    Add-Type -AssemblyName System.Windows.Forms
    $shell=New-Object -ComObject WScript.Shell
    $null=$shell.AppActivate($ui.Id)
    foreach($text in 'tray','TrayWord'){
        [Windows.Forms.Clipboard]::SetText($text)
        [Windows.Forms.SendKeys]::SendWait('^v')
        [Windows.Forms.SendKeys]::SendWait('{TAB}')
        Start-Sleep -Milliseconds 200
    }
    [Windows.Forms.SendKeys]::SendWait('{TAB}')
    [Windows.Forms.SendKeys]::SendWait(' ')
    Until { (Test-Path "$Directory\tables\user.dict") -and (Select-String -LiteralPath "$Directory\tables\user.dict" -SimpleMatch 'TrayWord' -Quiet) } 'Quick word did not save the entry'
    $ui.CloseMainWindow()|Out-Null
    Until {$ui.HasExited} 'Settings did not close'
    # Start the idle clock only after the settings window and last client have closed.
    Start-Sleep -Seconds 32
    Start-Sleep -Seconds 32
    if($helper.HasExited -or ![TrayProbe]::HasIcon($window)){throw 'Idle engine or tray exited'}
    "PASS tray, login entry, restart during preedit, quick word and idle residency; engine PID=$($helper.Id)"
}finally{
    if($pipe){$pipe.Dispose()}
    if($ui -and !$ui.HasExited){Stop-Process -Id $ui.Id}
    if($helper -and !$helper.HasExited){Stop-Process -Id $helper.Id}
    if((Get-ItemProperty $run -Name $name -EA SilentlyContinue).$name -eq ('"'+$exe+'" --start-input-engine')){Remove-ItemProperty -LiteralPath $run -Name $name}
}
