# In the isolated Sandbox used by windows-quick-word. The original check leaves
# its WPF editor focused and a newly created aaq / 甲乙 pair on disk.
$ErrorActionPreference = 'Stop'
. C:\Browser-Source\scripts\quick-word.ps1
$results = 'C:\Browser-Results'
$app = 'C:\Browser-App'
$configPath = "$app\config.toml"
$userPath = "$app\tables\user.dict"
$utf8 = [Text.UTF8Encoding]::new($false)
function BackupCommand($request) {
    $id = [Guid]::NewGuid().ToString('N')
    $inputFile = "$app\request-$id.json"
    $output = "$results\action-$id.json"
    $body = @{config=$configPath; actions=@(@{action='backup';request=$request})} | ConvertTo-Json -Depth 12
    [IO.File]::WriteAllText($inputFile,$body,$utf8)
    $process = Start-Process "$app\settings.exe" -ArgumentList "--automation $inputFile --output $output" -PassThru -WindowStyle Hidden -Wait
    $report = Get-Content -Raw -Encoding UTF8 $output | ConvertFrom-Json
    if ($process.ExitCode -ne 0 -or !$report.ok) { throw $report.error }
    $report.results[0].backup
}
function ApplyPackage($options) {
    $request = @{action='Restore';file="$results\android.mwb";options=$options}
    $preview = BackupCommand $request
    $request.revision = $preview.revision
    $done = BackupCommand $request
    if (($done.lines -join '|') -cne ($preview.lines -join '|')) {throw 'Preview did not match the result'}
    $done.lines | Add-Content "$results\transfer.txt" -Encoding UTF8
}
function TypeAtEnd($code,$expected) {
    FocusHost
    $end=$range.DocumentRange
    $end.MoveEndpointByRange('Start',$end,'End'); $end.Select()
    foreach($letter in $code.ToUpperInvariant().ToCharArray()){ Key ([int]$letter) }
    Key 32
    Until {$value.Current.Value -ceq $expected} "code $code produced [$($value.Current.Value)]"
    AssertHost $expected ''
    if (!$editor.Current.HasKeyboardFocus) {throw 'Editor lost focus'}
    "PASS $code → $expected" | Add-Content "$results\transfer.txt" -Encoding UTF8
}
try {
    $items=(BackupCommand @{action='List'}).items
    $table=@($items | Where-Object { $_.name -eq 'main.dict' })
    if($table.Count -ne 1){throw 'Missing source table'}
    BackupCommand @{action='Export';file="$results\windows.mwb";selected=@($table[0].id,'words')} | Out-Null
    $deadline=(Get-Date).AddMinutes(12)
    while(!(Test-Path "$results\android-ready") -and (Get-Date) -lt $deadline){Start-Sleep -Seconds 1}
    if(!(Test-Path "$results\android-ready")){throw 'Android package did not arrive'}
    $source=(BackupCommand @{action='Inspect';file="$results\android.mwb"}).items
    $table=@($source | Where-Object { $_.kind -eq 'table' })
    if($table.Count -ne 1){throw 'Unexpected number of Android tables'}
    $configHash=(Get-FileHash $configPath).Hash
    ApplyPackage @{selected=@('words')}
    if($configHash -cne (Get-FileHash $configPath).Hash){throw 'Words-only restore changed config'}
    $rows=[IO.File]::ReadAllLines($userPath)
    foreach($code in 'aaq','xxy'){
        if(@($rows | Where-Object { $_.StartsWith($code+[char]9+'甲乙'+[char]9) }).Count -ne 1){throw "Missing or repeated word $code"}
    }
    Start-Sleep -Seconds 2
    TypeAtEnd 'xxy' '前甲乙后甲乙甲乙'
    ApplyPackage @{selected=@($table[0].id);activate=$table[0].id}
    Start-Sleep -Seconds 2
    FocusHost
    $value.SetValue('甲乙')
    $range.DocumentRange.FindText('甲乙',$false,$false).Select()
    OpenPanel
    Key 13
    Closed
    FocusHost
    AssertHost '甲乙' '甲乙'
    if(!([IO.File]::ReadAllText($userPath).Contains('xxyy'+[char]9+'甲乙'+[char]9))){throw 'Imported phone rule did not generate xxyy'}
    TypeAtEnd 'xxyy' '甲乙甲乙'
    'PASS custom full codes and rule → xxyy' | Add-Content "$results\transfer.txt" -Encoding UTF8
    'passed' | Set-Content "$results\passed.txt"
} catch {
    $_ | Out-String | Set-Content "$results\migration-failure.txt" -Encoding UTF8
    throw
}
