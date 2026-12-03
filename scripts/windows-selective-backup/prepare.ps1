param([Parameter(Mandatory)][string]$Output)
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot\..\..").Path
$qa=[IO.Path]::GetFullPath($Output)
if (Test-Path -LiteralPath $qa) {throw '请指定新的验收目录'}
foreach ($dir in 'app\tables','scripts','results') { [IO.Directory]::CreateDirectory((Join-Path $qa $dir)) | Out-Null }
foreach ($name in 'settings.exe','im_engine.dll') {
    Copy-Item -LiteralPath (Join-Path "$root\target\debug" $name) -Destination "$qa\app"
}
$utf8=[Text.UTF8Encoding]::new($false)
[IO.File]::WriteAllText("$qa\app\config.toml",@"
[basic]
auto_commit_unique=false
[dictionary]
system_table="tables/main.dict"
user_table="tables/user.dict"
enable_user_dict=true
"@,$utf8)
$fixture=@"
---
phrase:
  mode: custom
  full_codes: { 甲: [aazz], 乙: [bbzz] }
  rules:
    - min: 2
      max: 2
      segments: [{ character: 1, first: 1, last: 2 }, { character: 2, first: 1, last: 2 }]
---
aaaa	甲	80
bbbb	乙	70
aabb	原词	20
"@
[IO.File]::WriteAllText("$qa\app\tables\main.dict",$fixture,$utf8)
$files=@{
    'host.ps1'='windows-expression-browser\host.ps1'
    'start.ps1'='windows-expression-browser\start.ps1'
    'quick-word.ps1'='windows-quick-word\verify.ps1'
    'second-host.ps1'='windows-quick-word\second-host.ps1'
    'verify.ps1'='windows-selective-backup\verify.ps1'
}
foreach ($name in $files.Keys) {
    $body=[IO.File]::ReadAllText((Join-Path "$root\scripts" $files[$name]))
    if ($name -eq 'quick-word.ps1') { $body=$body.Replace('C:\Browser-Results\passed.txt','C:\Browser-Results\quick-passed.txt') }
    [IO.File]::WriteAllText("$qa\scripts\$name",$body,[Text.UTF8Encoding]::new($true))
}
$source=[Security.SecurityElement]::Escape($qa)
$wsb=@"
<Configuration><Networking>Disable</Networking><MemoryInMB>4096</MemoryInMB>
<MappedFolders>
<MappedFolder><HostFolder>$source</HostFolder><SandboxFolder>C:\Browser-Source</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
<MappedFolder><HostFolder>$source\results</HostFolder><SandboxFolder>C:\Browser-Results</SandboxFolder><ReadOnly>false</ReadOnly></MappedFolder>
</MappedFolders>
<LogonCommand><Command>powershell.exe -NoProfile -ExecutionPolicy RemoteSigned -STA -File C:\Browser-Source\scripts\start.ps1</Command></LogonCommand>
</Configuration>
"@
[IO.File]::WriteAllText("$qa\test.wsb",$wsb,$utf8)
Get-FileHash "$qa\app\*.exe","$qa\app\*.dll" | Select-Object Path,Hash | ConvertTo-Json | Set-Content "$qa\results\build.json"
$qa
