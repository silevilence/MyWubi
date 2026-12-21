param(
    [string]$Target = "$PSScriptRoot\..\target",
    [string]$Output = "$Target\shared-search-$(Get-Date -Format yyyyMMdd-HHmmss)",
    [switch]$PrepareOnly
)
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath($Output)
if (Test-Path -LiteralPath $root) { throw "Use a fresh results directory $root" }
$source = New-Item -ItemType Directory -Path "$root\source"
$results = New-Item -ItemType Directory -Path "$root\results"
foreach ($name in 'im_engine','tip_entry') {
    Copy-Item -LiteralPath "$Target\debug\$name.dll" -Destination $source
    Copy-Item -LiteralPath "$Target\i686-pc-windows-msvc\debug\$name.dll" -Destination "$source\$($name)_x86.dll"
}
Copy-Item -LiteralPath "$Target\debug\settings.exe" -Destination $source
Copy-Item -LiteralPath "$PSScriptRoot\..\examples\skins\bamboo-windows.mywubi-skin" -Destination $source
Get-ChildItem $source -File | Get-FileHash | ConvertTo-Json | Set-Content "$root\build.json"
Copy-Item -LiteralPath "$PSScriptRoot\windows-expression-browser\interop.cs" -Destination $source
foreach ($path in 'windows-expression-browser\host.ps1','windows-shared-search\verify.ps1') {
    $name = Split-Path $path -Leaf
    [IO.File]::WriteAllText("$source\$name",[IO.File]::ReadAllText("$PSScriptRoot\$path"),[Text.UTF8Encoding]::new($true))
}
$configuration = @"
<Configuration>
<Networking>Disable</Networking><MemoryInMB>4096</MemoryInMB>
<MappedFolders>
<MappedFolder><HostFolder>$([Security.SecurityElement]::Escape($source.FullName))</HostFolder><SandboxFolder>C:\Search-Test</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
<MappedFolder><HostFolder>$([Security.SecurityElement]::Escape($results.FullName))</HostFolder><SandboxFolder>C:\Browser-Results</SandboxFolder><ReadOnly>false</ReadOnly></MappedFolder>
</MappedFolders>
<LogonCommand><Command>powershell.exe -NoProfile -WindowStyle Hidden -STA -ExecutionPolicy RemoteSigned -File C:\Search-Test\verify.ps1</Command></LogonCommand>
</Configuration>
"@
[IO.File]::WriteAllText("$root\search.wsb",$configuration)
if (!$PrepareOnly) {
    Start-Process WindowsSandbox.exe -ArgumentList ('"'+$root+'\search.wsb"') -WindowStyle Hidden
}
$root
