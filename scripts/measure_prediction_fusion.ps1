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
    [string]$PairedFixture,
    [string]$BeforeReplay,
    [switch]$Sparse,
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
$requests = 300 + 100 * $TestPasses
$programs = [ordered]@{ current = $exe }
if ($PairedFixture) {
    if (!$BeforeReplay -or $Holdout -or $TestPasses -ne 1) {
        throw 'PairedFixture requires BeforeReplay and a single pass without Holdout.'
    }
    if (!$PSBoundParameters.ContainsKey('Methods')) {
        $Methods = @('fusion','only-ngram','no-general')
    }
    if ($Methods | Where-Object { $_ -in @('baseline','dictionary') }) {
        throw 'Paired replay requires fusion or an ablation method.'
    }
    $programs = [ordered]@{ before=(Resolve-Path -LiteralPath $BeforeReplay).Path; after=$exe }
    $corpus = if ($Sparse) { '--sparse' } else { '--paired' }
    $fixture = (Resolve-Path -LiteralPath $PairedFixture).Path
    $fixtureHash = (Get-FileHash -LiteralPath $fixture).Hash
    $count = [IO.File]::ReadAllLines($fixture).Length
    $requests = [int][Math]::Ceiling($count / 5.0)
    $history = if ($Sparse) { [Math]::Min(10, $count - $requests) } else { $count - $requests }
    $extra = @($fixture)
} elseif ($Sparse -or $BeforeReplay) {
    throw 'Specify PairedFixture for before/after or sparse comparisons.'
}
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
        before_sha256=if ($PairedFixture) { (Get-FileHash -LiteralPath $programs.before).Hash }
        fixture_sha256=if ($PairedFixture) { $fixtureHash }
        sparse_only=[bool]$Sparse
        dictionary_sha256=(Get-FileHash -LiteralPath $dictionary).Hash
        model_id=$manifest.id
        model_version=$manifest.version
        model_sha256=($manifest.files | Where-Object path -EQ $manifest.model).sha256
        wait_ms=$WaitMs
        rounds=$Rounds
        holdout=[bool]$Holdout -or [bool]$PairedFixture
        test_passes=$TestPasses
        requests=$requests
        methods=$Methods
        counter=if ($energy) { $counter } else { $null }
        boundary='Entire machine CPU package during one process, including load, training, all validation/test requests and exit. Not battery energy.'
    } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $directory 'meta.json') -Encoding utf8
    $runs = @(foreach ($method in $Methods) {
        foreach ($build in $programs.Keys) {
            [pscustomobject]@{ Method=$method; Build=$build; Program=$programs[$build] }
        }
    })
    for ($round=1; $round -le $Rounds; $round++) {
        $order = $runs.Clone()
        if ($round % 2 -eq 0) { [Array]::Reverse($order) }
        foreach ($run in $order) {
            $method = $run.Method
            if ($method -notin @('baseline','dictionary','fusion','no-general','no-neural','no-ngram','only-ngram','only-neural','general')) {
                throw 'Unknown replay method.'
            }
            $name = if ($PairedFixture) { "$($run.Build)-$method" } else { $method }
            $path = Join-Path $directory "$name-$round"
            $before = if ($energy) { $energy.RawValue }
            $start = if ($meterTime) { $meterTime.RawValue }
            $watch = [Diagnostics.Stopwatch]::StartNew()
            & $run.Program $method $dictionary $model $corpus $WaitMs @extra > "$path.json" 2> "$path.stderr"
            $watch.Stop()
            $end = if ($meterTime) { $meterTime.RawValue }
            $after = if ($energy) { $energy.RawValue }
            if ($LASTEXITCODE -ne 0) { throw "Replay failed for $method, see $path.stderr" }
            $report = Get-Content -Raw -LiteralPath "$path.json" | ConvertFrom-Json
            $cohort = $report.test.all
            if ($PairedFixture) {
                # The initial comparison binary labels its only cohort 'all'
                # even with --sparse. New builds use the regular sparse group.
                if ($Sparse -and $report.test.sparse.samples -gt 0) {
                    $cohort = $report.test.sparse
                }
                if (!$report.holdout -or $report.paired.sparse -ne [bool]$Sparse -or
                    ($report.split -join ',') -ne "$history,0,$requests" -or
                    $report.test.all.samples + $report.test.sparse.samples -ne $requests -or
                    $cohort.samples -ne $requests -or $report.paired.ranks.Length -ne $requests -or
                    $report.budget_ms -ne $WaitMs -or $report.method -ne $method -or
                    ($method -eq 'fusion' -and !$report.model) -or
                    (Get-FileHash -LiteralPath $fixture).Hash -ne $fixtureHash) {
                    throw "Paired run mismatch for $name."
                }
            } elseif (!$report.authored -or $report.holdout -ne [bool]$Holdout -or $report.test.all.samples -ne (100 * $TestPasses) -or $report.test.sparse.samples -ne 100) {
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
                top1=$cohort.top1
                top3=$cohort.top3
                p50_us=$cohort.first_p50_us
                p95_us=$cohort.first_p95_us
                timeout=$cohort.timeout
                repeated=if (!$Sparse) { $report.test.repeated.top1 }
                new_context=if (!$Sparse) { $report.test.new_context.top1 }
                changed=if (!$Sparse) { $report.test.changed.top1 }
                sparse=if ($Sparse) { $cohort.top1 } else { $report.test.sparse.top1 }
            }
            if ($PairedFixture) {
                $row.build = $run.Build
                $row.cpu_us = $report.paired.cpu_us
                $row.replay_us = $report.paired.elapsed_us
                $row.submissions = $report.paired.general_submissions
                $row.coverage = $cohort.coverage
                $row.false_positive = $cohort.false_positive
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
