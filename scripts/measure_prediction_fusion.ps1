# Compare the same authored replay in fresh processes. Reuse the local model.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ModelDirectory,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string]$Replay = 'target/release/examples/prediction_quality.exe',
    [string]$Table = 'tables/wubi86.dict',
    [ValidateRange(50,1000)][int]$WaitMs = 200,
    [ValidateRange(1,20)][int]$Rounds = 3,
    [switch]$Holdout,
    [ValidateRange(1,1000)][int]$TestPasses = 1,
    [string[]]$Methods = @('dictionary','only-ngram','only-neural','no-general',
                           'baseline','fusion','no-neural','no-ngram','general')
)
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $Replay).Path
$model = (Resolve-Path -LiteralPath $ModelDirectory).Path
$dictionary = (Resolve-Path -LiteralPath $Table).Path
$corpus = if ($Holdout) { '--holdout' } else { '-' }
$extra = @()
if ($TestPasses -gt 1) {
    if ($Holdout -or ($Methods | Where-Object { $_ -notin @('dictionary','only-ngram','only-neural','no-general') })) {
        throw 'Repeated passes support only personal routes and dictionary on the original fixture.'
    }
    $extra = @($TestPasses)
}
$manifest = Get-Content -LiteralPath (Join-Path $model 'manifest.json') -Raw | ConvertFrom-Json
$directory = [IO.Path]::GetFullPath($OutputDirectory)
if (Test-Path -LiteralPath $directory) { throw 'Choose a new directory to preserve previous measurements.' }
[void][IO.Directory]::CreateDirectory($directory)
$energy = $null
$meterTime = $null
$counter = 'RAPL_Package0_PKG'
try {
    $energy = [Diagnostics.PerformanceCounter]::new('Energy Meter', 'Energy', $counter, $true)
    $meterTime = [Diagnostics.PerformanceCounter]::new('Energy Meter', 'Time', $counter, $true)
    $null = $energy.RawValue
    $null = $meterTime.RawValue
} catch {
    Write-Warning 'CPU package energy unavailable. Leaving joules and meter_ms null.'
    if ($energy) { $energy.Dispose() }
    if ($meterTime) { $meterTime.Dispose() }
    $energy = $null
    $meterTime = $null
}
try {
    @{
        replay_sha256=(Get-FileHash -LiteralPath $exe).Hash
        dictionary_sha256=(Get-FileHash -LiteralPath $dictionary).Hash
        model_id=$manifest.id
        model_version=$manifest.version
        wait_ms=$WaitMs
        rounds=$Rounds
        holdout=[bool]$Holdout
        test_passes=$TestPasses
        requests=300 + 100 * $TestPasses
        methods=$Methods
        counter=if ($energy) { $counter } else { $null }
        boundary='Entire machine CPU package during one process, including load, training, all validation/test requests and exit. Not battery energy.'
    } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $directory 'meta.json') -Encoding utf8
    for ($round=1; $round -le $Rounds; $round++) {
        $order = $Methods.Clone()
        if ($round % 2 -eq 0) { [Array]::Reverse($order) }
        foreach ($method in $order) {
            if ($method -notin @('baseline','dictionary','fusion','no-general','no-neural','no-ngram','only-ngram','only-neural','general')) {
                throw 'Unknown replay method.'
            }
            $path = Join-Path $directory "$method-$round"
            $before = if ($energy) { $energy.RawValue }
            $start = if ($meterTime) { $meterTime.RawValue }
            $watch = [Diagnostics.Stopwatch]::StartNew()
            & $exe $method $dictionary $model $corpus $WaitMs @extra > "$path.json" 2> "$path.stderr"
            $watch.Stop()
            $end = if ($meterTime) { $meterTime.RawValue }
            $after = if ($energy) { $energy.RawValue }
            if ($LASTEXITCODE -ne 0) { throw "Replay failed for $method, see $path.stderr" }
            $report = Get-Content -Raw -LiteralPath "$path.json" | ConvertFrom-Json
            if (!$report.authored -or $report.holdout -ne [bool]$Holdout -or $report.test.all.samples -ne (100 * $TestPasses) -or $report.test.sparse.samples -ne 100) {
                throw 'Unpaired replay inputs.'
            }
            $measured = $null -ne $energy -and $after -gt $before -and $end -gt $start
            $row = [ordered]@{
                method=$method
                round=$round
                elapsed_ms=$watch.ElapsedMilliseconds
                meter_ms=if ($measured) { $end-$start }
                # The meter reports pico-watt-hours. 1 pWh = 3.6e-9 J.
                joules=if ($measured) { [math]::Round(($after-$before)*3.6e-9,3) }
                peak_bytes=$report.peak_bytes
                top1=$report.test.all.top1
                top3=$report.test.all.top3
                p50_us=$report.test.all.first_p50_us
                p95_us=$report.test.all.first_p95_us
                timeout=$report.test.all.timeout
                repeated=$report.test.repeated.top1
                new_context=$report.test.new_context.top1
                changed=$report.test.changed.top1
                sparse=$report.test.sparse.top1
            }
            $line = $row | ConvertTo-Json -Compress
            Add-Content -LiteralPath (Join-Path $directory 'measurements.jsonl') -Encoding utf8 -Value $line
            Write-Output $line
        }
    }
} finally {
    if ($energy) { $energy.Dispose() }
    if ($meterTime) { $meterTime.Dispose() }
}
