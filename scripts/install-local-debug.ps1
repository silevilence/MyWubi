# Run from a 64-bit PowerShell as the daily input-method user.
# Existing portable data stays at its original path, including frequency keys.
[CmdletBinding()]
param([switch]$SkipBuild, [switch]$Publish, [string]$UserSid)
$ErrorActionPreference = 'Stop'
if (![Environment]::Is64BitProcess) { throw 'Use 64-bit PowerShell.' }
$repo = Split-Path -Parent $PSScriptRoot
$build = Join-Path $repo 'target'
$profiles = Join-Path $env:LOCALAPPDATA 'MyWubi\test-builds'
$runtime = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'MyWubi Debug Runtime'
$entry = Join-Path $runtime 'entry'
$versions = Join-Path $runtime 'versions'
$marker = Join-Path $versions 'active-version'
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$clsid = 'SOFTWARE\Classes\CLSID\{C9F2EAA4-0AB7-49C6-9F2C-8B8FA8D5FFD8}\InprocServer32'
$files = [ordered]@{
    'im_engine.dll' = 'debug\im_engine.dll'
    'im_engine_x86.dll' = 'i686-pc-windows-msvc\debug\im_engine.dll'
    'settings.exe' = 'debug\settings.exe'
    'skin_editor.exe' = 'debug\skin_editor.exe'
}
foreach ($table in 'english.dict', 'pinyin.dict', 'wubi06.dict', 'wubi86.dict') {
    $files["tables\$table"] = "debug\tables\$table"
}
function RegisteredDll($view) {
    $hive = [Microsoft.Win32.RegistryKey]::OpenBaseKey('LocalMachine', $view)
    try {
        $key = $hive.OpenSubKey($clsid)
        if ($key) { try { return $key.GetValue('') } finally { $key.Dispose() } }
    } finally { $hive.Dispose() }
}
function Hash($path) { (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash }
function ActiveGeneration {
    $name = [IO.File]::ReadAllText($marker).Trim()
    if ($name -notmatch '^1\.0\.[1-9][0-9]*$') { throw "Invalid debug generation: $name" }
    Join-Path $versions $name
}
function SetMarker($path, $value) {
    $tmp = Join-Path (Split-Path -Parent $path) ([guid]::NewGuid().ToString())
    [IO.File]::WriteAllText($tmp, $value)
    if ([IO.File]::Exists($path)) {
        [IO.File]::Replace($tmp, $path, [Management.Automation.Language.NullString]::Value)
    } else { [IO.File]::Move($tmp, $path) }
}

if ($Publish) {
    if ($UserSid -ne $sid) { throw 'Approve elevation with the same Windows account.' }
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    if (!([Security.Principal.WindowsPrincipal]::new($identity)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Administrator rights required.' }
    $old64 = RegisteredDll Registry64
    $old32 = RegisteredDll Registry32
    $stable64 = Join-Path $entry 'tip_entry.dll'
    $stable32 = Join-Path $entry 'tip_entry_x86.dll'
    $profileMarker = Join-Path $entry 'profile-name'
    if (Test-Path -LiteralPath $profileMarker) {
        $name = [IO.File]::ReadAllText($profileMarker).Trim()
    } elseif ($old64) {
        $name = Split-Path -Leaf (Split-Path -Parent $old64)
    } else { throw 'No existing local debug installation.' }
    if ($name -notmatch '^[a-zA-Z0-9][a-zA-Z0-9._-]*$') { throw 'Invalid portable profile name.' }
    $dataDirectory = Join-Path $profiles $name
    if (!(Test-Path -LiteralPath "$dataDirectory\config.toml" -PathType Leaf)) { throw 'Existing portable configuration missing.' }
    if ($old64 -notin @("$dataDirectory\im_engine.dll", $stable64) -or
        $old32 -notin @("$dataDirectory\im_engine_x86.dll", $stable32)) { throw 'Registration belongs to another installation.' }
    [void][IO.Directory]::CreateDirectory($runtime)
    $lock = [IO.File]::Open((Join-Path $runtime 'deploy.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
    try {
        [void][IO.Directory]::CreateDirectory($entry)
        [void][IO.Directory]::CreateDirectory($versions)
        $current = if (Test-Path -LiteralPath $marker) { ActiveGeneration }
        $same = [bool]$current
        foreach ($file in $files.Keys) {
            $src = Join-Path $build $files[$file]
            if (!$same -or (Hash $src) -ne (Hash (Join-Path $current $file))) { $same = $false }
        }
        if (!$same) {
            $last = 0
            foreach ($d in (Get-ChildItem -LiteralPath $versions -Directory)) {
                if ($d.Name -match '^1\.0\.(\d+)$') { $last = [Math]::Max([long]$last, [long]$Matches[1]) }
            }
            $generation = '1.0.' + ($last + 1)
            $next = Join-Path $versions $generation
            [void][IO.Directory]::CreateDirectory($next)
            [void][IO.Directory]::CreateDirectory((Join-Path $next 'tables'))
            foreach ($file in $files.Keys) {
                $src = Join-Path $build $files[$file]
                $dst = Join-Path $next $file
                [IO.File]::Copy($src, $dst)
                if ((Hash $src) -ne (Hash $dst)) { throw "Incomplete copy: $file" }
            }
            [IO.File]::WriteAllText((Join-Path $next 'lease'), '')
        } else { $generation = Split-Path -Leaf $current }
        # The pinned entry exposes the V1 routing ABI and survives engine updates.
        foreach ($pair in @(@($stable64,'debug\tip_entry.dll'), @($stable32,'i686-pc-windows-msvc\debug\tip_entry.dll'))) {
            if (![IO.File]::Exists($pair[0])) {
                $tmp = Join-Path $entry ([guid]::NewGuid().ToString())
                [IO.File]::Copy((Join-Path $build $pair[1]), $tmp)
                [IO.File]::Move($tmp, $pair[0])
            }
        }
        if (![IO.File]::Exists($profileMarker)) { SetMarker $profileMarker $name }
        $baseline = Join-Path $entry 'baseline-version'
        if (![IO.File]::Exists($baseline)) { SetMarker $baseline $generation }
        if (!$same) { SetMarker $marker $generation }
        if ($old64 -ne $stable64 -or $old32 -ne $stable32) {
            $p = Start-Process "$env:SystemRoot\System32\regsvr32.exe" -ArgumentList ('/s "' + $stable64 + '"') -WindowStyle Hidden -PassThru -Wait
            if ($p.ExitCode -ne 0) { throw "RegisterServer exit $($p.ExitCode)" }
        }
        if ((RegisteredDll Registry64) -ne $stable64 -or (RegisteredDll Registry32) -ne $stable32) { throw 'Incomplete TSF registration.' }
    } finally { $lock.Dispose() }
    return
}

if (!$SkipBuild) {
    Push-Location -LiteralPath $repo
    try {
        cargo build --locked -p tip_entry -p im_engine -p settings
        if ($LASTEXITCODE) { throw '64-bit build failed.' }
        cargo build --locked --target i686-pc-windows-msvc -p tip_entry -p im_engine
        if ($LASTEXITCODE) { throw '32-bit build failed.' }
    } finally { Pop-Location }
}
$hostExe = (Get-Process -Id $PID).Path
$publishArgs = '-NoProfile -File "' + $PSCommandPath + '" -Publish -UserSid ' + $sid
$p = Start-Process $hostExe -Verb RunAs -ArgumentList $publishArgs -WindowStyle Hidden -PassThru -Wait
if ($p.ExitCode -ne 0) { throw "Debug deployment failed ($($p.ExitCode))." }
$generation = ActiveGeneration
$settings = Join-Path $generation 'settings.exe'
$shell = New-Object -ComObject WScript.Shell
$link = $shell.CreateShortcut((Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'MyWubi 调试版设置.lnk'))
$link.TargetPath = $settings
$link.WorkingDirectory = $generation
$link.IconLocation = "$settings,0"
$link.Save()
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$startup = Get-ItemPropertyValue -LiteralPath $run -Name MyWubi -ErrorAction SilentlyContinue
if ($startup -and $startup -match '^"([^"]+)" --start-input-engine$') {
    $old = $Matches[1]
    if ($old.StartsWith("$profiles\", 'OrdinalIgnoreCase') -or $old.StartsWith("$versions\", 'OrdinalIgnoreCase')) {
        Set-ItemProperty -LiteralPath $run -Name MyWubi -Value ('"' + $settings + '" --start-input-engine')
        $p = Start-Process $settings -ArgumentList '--start-input-engine' -WindowStyle Hidden -PassThru
        # Wait only for the launcher. Its engine runs for the entire session.
        if (!$p.WaitForExit(15000) -or $p.ExitCode -ne 0) { throw 'Could not start debug input engine.' }
    }
}
Write-Output "Active debug generation: $generation"
