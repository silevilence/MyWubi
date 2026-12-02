param(
    [Parameter(Mandatory)][string]$Setup,
    [Parameter(Mandatory)][string]$Package,
    [Parameter(Mandatory)][version]$Version
)
$ErrorActionPreference = 'Stop'
$Setup = (Get-Item -LiteralPath $Setup).FullName
$payload = Get-Item -LiteralPath $Package
# Velopack appends the full nupkg to its generated setup. Embed it only once
# and fail the build if a new packer changes that layout.
$stream = [IO.File]::OpenRead($Setup)
try {
    [void]$stream.Seek(-$payload.Length, [IO.SeekOrigin]::End)
    $digest = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash
} finally { $stream.Dispose() }
if ($digest -ne (Get-FileHash -LiteralPath $Package -Algorithm SHA256).Hash) {
    throw 'The embedded Velopack package differs from the release package.'
}
$work = New-Item -ItemType Directory (Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString('N')))
try {
    $metadata = Join-Path $work.FullName 'Payload.cs'
    @"
using System.Reflection;
[assembly: AssemblyTitle("MyWubi 安装程序")]
[assembly: AssemblyProduct("MyWubi")]
[assembly: AssemblyVersion("$Version")]
internal static class Payload {
    internal const string Version = "$Version";
    internal const long Length = $($payload.Length)L;
    internal const string Sha256 = "$digest";
}
"@ | Set-Content -LiteralPath $metadata -Encoding utf8
    $output = Join-Path $work.FullName 'MyWubi-win-Setup.exe'
    $compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    & $compiler /nologo /target:winexe /platform:x64 /optimize+ /codepage:65001 "/out:$output" `
        "/resource:$Setup,VelopackSetup" "/win32icon:$PSScriptRoot\..\assets\branding\mywubi.ico" `
        /reference:System.IO.Compression.dll /reference:System.ServiceProcess.dll `
        "$PSScriptRoot\WindowsSetup.cs" "$PSScriptRoot\WindowsRuntime.cs" $metadata
    if ($LASTEXITCODE -ne 0) { throw 'Unable to build the Windows setup launcher.' }
    Copy-Item -LiteralPath $output -Destination $Setup -ErrorAction Stop
} finally {
    # Only files created by this invocation are temporary.
    foreach ($name in 'Payload.cs','MyWubi-win-Setup.exe') {
        $item = Join-Path $work.FullName $name
        if (Test-Path -LiteralPath $item) { Remove-Item -LiteralPath $item -ErrorAction Stop }
    }
    Remove-Item -LiteralPath $work.FullName -ErrorAction Stop
}
