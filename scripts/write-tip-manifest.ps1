param(
    [Parameter(Mandatory)][string]$Directory,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$SigningKey,
    [string]$Signer = (Join-Path $PSScriptRoot "../target/release/sign_engine.exe")
)
$ErrorActionPreference = 'Stop'

# Read the PE header even for -SkipBuild. A stale x64 copy named "x86" would
# otherwise only be detected in a user's first 32-bit host.
function Get-EngineDigest([string]$Name, [int]$Machine) {
    $path = Join-Path $Directory $Name
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($path))
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Invalid DOS header: $path" }
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne $Machine) {
            throw "Unexpected PE architecture: $path"
        }
        $reader.BaseStream.Position += 16
        if (($reader.ReadUInt16() -band 0x2000) -eq 0) { throw "Expected DLL: $path" }
        $reader.BaseStream.Position = 0
        $sha = [Security.Cryptography.SHA256]::Create()
        try { return [BitConverter]::ToString($sha.ComputeHash($reader.BaseStream)).Replace('-', '').ToLowerInvariant() }
        finally { $sha.Dispose() }
    } finally { $reader.Dispose() }
}

$dumpbin = (Get-Command dumpbin.exe -ErrorAction SilentlyContinue).Source
if (!$dumpbin) {
    $vswhere = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft Visual Studio/Installer/vswhere.exe'
    $dumpbin = & $vswhere -latest -products '*' -find 'VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1
}
if (!$dumpbin) { throw '无法定位用于检查输入法入口的 dumpbin.exe' }
foreach ($dll in @('tip_entry.dll','tip_entry_x86.dll','im_engine.dll','im_engine_x86.dll')) {
    $names = @('DllGetClassObject','DllCanUnloadNow','DllRegisterServer','DllUnregisterServer')
    if ($dll.StartsWith('im_engine')) { $names += @('MyWubiCanSwitchEngineV1','MyWubiSetKeyRoutingV1') }
    else { $null = Get-EngineDigest $dll $(if ($dll.Contains('_x86')) { 0x14c } else { 0x8664 }) }
    $exports = & $dumpbin /nologo /exports (Join-Path $Directory $dll) | Out-String
    if ($LASTEXITCODE) { throw "无法检查 $dll 的导出函数" }
    foreach ($name in $names) {
        if ($exports -cnotmatch ("(?m)\s" + [regex]::Escape($name) + "(?:\s|$)")) { throw "$dll 缺少固定入口需要的 $name" }
    }
}
$files = @(foreach ($pair in @(@('im_engine.dll',0x8664),@('im_engine_x86.dll',0x14c))) {
    [ordered]@{ name=$pair[0]; bytes=(Get-Item -LiteralPath (Join-Path $Directory $pair[0])).Length; sha256=(Get-EngineDigest $pair[0] $pair[1]) }
})
$worker = Get-Item -LiteralPath (Join-Path $Directory 'settings.exe')
$files += [ordered]@{ name='settings.exe'; bytes=$worker.Length; sha256=(Get-FileHash -LiteralPath $worker.FullName).Hash.ToLowerInvariant() }
$manifest = [ordered]@{
    format = 1
    version = $Version
    files = $files
}
$manifestPath = Join-Path $Directory 'tip-engine.json'
[IO.File]::WriteAllText($manifestPath, ($manifest | ConvertTo-Json -Depth 4), [Text.UTF8Encoding]::new($false))
# OpenSSL and the release secret both use unencrypted PKCS#8 PEM. When the
# file is DPAPI-protected the plaintext exists only in this process and pipe.
if (!(Test-Path -LiteralPath $Signer -PathType Leaf)) { throw "找不到发布签名工具 $Signer" }
$pem = [IO.File]::ReadAllBytes($SigningKey)
if ([IO.Path]::GetExtension($SigningKey) -eq '.dpapi') {
    $pem = [Security.Cryptography.ProtectedData]::Unprotect($pem, $null, [Security.Cryptography.DataProtectionScope]::CurrentUser)
}
try {
    $text = [Text.Encoding]::ASCII.GetString($pem)
    $der = [Convert]::FromBase64String($text.Replace('-----BEGIN PRIVATE KEY-----','').Replace('-----END PRIVATE KEY-----',''))
    try {
        $info = [Diagnostics.ProcessStartInfo]::new()
        $info.FileName = (Resolve-Path -LiteralPath $Signer).Path
        $info.Arguments = '"' + (Resolve-Path -LiteralPath $Directory).Path.TrimEnd('\') + '"'
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.RedirectStandardInput = $true
        $process = [Diagnostics.Process]::Start($info)
        try {
            $process.StandardInput.BaseStream.Write($der, 0, $der.Length)
            $process.StandardInput.BaseStream.Close()
            $process.WaitForExit()
            if ($process.ExitCode) { throw '引擎清单签名失败' }
        } finally { $process.Dispose() }
    } finally { [Array]::Clear($der, 0, $der.Length) }
} finally { [Array]::Clear($pem, 0, $pem.Length) }
