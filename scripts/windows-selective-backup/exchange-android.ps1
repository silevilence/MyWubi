param(
    [Parameter(Mandatory)][string]$Results,
    [Parameter(Mandatory)][ValidatePattern('^emulator-[0-9]+$')][string]$Serial
)
# Use the isolated QA APK and acceptance host already installed in the emulator.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $Results).Path
$package = 'org.mywubi.backupqa'
$runner = "$package.test/androidx.test.runner.AndroidJUnitRunner"
function Invoke-Device([string[]]$Arguments) {
    $result = & adb -s $Serial @Arguments
    if ($LASTEXITCODE) { throw "adb failed: $($Arguments -join ' ')" }
    $result
}
function Test-Instrumentation([string]$Name, [string[]]$Arguments) {
    $log = Invoke-Device (@('shell','am','instrument','-w','-r') + $Arguments + $runner)
    $log | Set-Content (Join-Path $root "$Name.txt") -Encoding UTF8
    if (($log -join [Environment]::NewLine) -notmatch 'OK \(1 test\)') { throw "$Name failed; see $root" }
}
$deadline = (Get-Date).AddMinutes(10)
$incoming = Join-Path $root 'windows.mwb'
while (!(Test-Path -LiteralPath $incoming) -and (Get-Date) -lt $deadline) { Start-Sleep -Seconds 1 }
if (!(Test-Path -LiteralPath $incoming)) { throw 'Windows 端尚未生成备份包' }
$external = "/sdcard/Android/data/$package/files"
Invoke-Device @('shell','mkdir','-p',$external)
Invoke-Device @('push',$incoming,"$external/windows.mwb")
Test-Instrumentation 'android-migration' @('-e','selectiveMigration','true','-e','class','org.mywubi.QuickWordHostTest#selectiveBackupMigratesBetweenExternalEditors')
foreach ($name in 'android.mwb','android-proof.json') {
    $encoded = Invoke-Device @('shell','run-as',$package,'base64',"cache/$name")
    [IO.File]::WriteAllBytes((Join-Path $root $name), [Convert]::FromBase64String(($encoded -join '')))
}
'ready' | Set-Content (Join-Path $root 'android-ready')
Test-Instrumentation 'android-ui' @('-e','class','org.mywubi.SelectiveBackupSettingsTest')
