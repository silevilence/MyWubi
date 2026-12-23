param([string]$Output = "$PSScriptRoot\..\..\target\edge-hover")
$ErrorActionPreference = 'Stop'
$dir = [IO.Directory]::CreateDirectory([IO.Path]::GetFullPath($Output)).FullName
$compiler = "$env:SystemRoot\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
$flags = @('/nologo','/codepage:65001','/warnaserror+','/platform:x64','/optimize+')
$source = "$PSScriptRoot\EdgeHoverProbe.cs"
& $compiler @flags /main:Verify "/out:$dir\Verify.exe" $source "$PSScriptRoot\Verify.cs"
if ($LASTEXITCODE) { throw 'Failed to build hidden window checks' }
& "$dir\Verify.exe"
if ($LASTEXITCODE) { throw 'Hidden window checks failed' }
& $compiler @flags "/out:$dir\MyWubi-EdgeProbe.exe" $source
if ($LASTEXITCODE) { throw 'Failed to build Edge probe' }
Get-FileHash -LiteralPath "$dir\MyWubi-EdgeProbe.exe"
