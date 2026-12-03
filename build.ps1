# MyWubi Velopack 打包脚本
#
# 一键完成：Release 编译 → 产物暂存 → vpk pack 生成安装包(Setup.exe)/便携包(Portable.zip)/增量包(delta)
#
# 用法:
#   .\build.ps1                       # 版本号取自 Cargo.toml [workspace.package].version
#   .\build.ps1 -Version 0.2.0        # 显式指定版本号
#   .\build.ps1 -SkipBuild            # 跳过 cargo build（已有产物时）
#
# 产物输出至 .\Releases\

param(
    [string]$Version,
    [switch]$SkipBuild,
    [switch]$WithVulkan,
    [switch]$WithModels, # Deprecated: retained only to explain the unified workflow
    [string]$ComponentCatalog,
    [string]$ReleaseTag,
    [string]$EngineSigningKey = $env:MYWUBI_ENGINE_SIGNING_KEY,
    [string]$OutputDirectory,
    [string]$OnnxRuntime = $env:MYWUBI_ORT_DYLIB,
    [ValidateSet('windows', 'both')][string]$ReleaseScope = 'windows',
    [int]$PreviousAndroidCode
)

$ErrorActionPreference = "Stop"
if (!$EngineSigningKey) {
    $EngineSigningKey = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'MyWubi-Release/engine-ed25519.dpapi'
}
if (!$EngineSigningKey -or !(Test-Path -LiteralPath $EngineSigningKey -PathType Leaf)) {
    throw '请通过 -EngineSigningKey 或 MYWUBI_ENGINE_SIGNING_KEY 指定项目 Ed25519 发布私钥文件。'
}

$repoRoot = $PSScriptRoot
$targetDir = Join-Path $repoRoot "target\release"
$stagingDir = Join-Path $repoRoot "target\velopack-staging"
$releasesDir = if ($OutputDirectory) { [IO.Path]::GetFullPath($OutputDirectory) } else { Join-Path $repoRoot "Releases" }

# ── 1. 解析版本号 ───────────────────────────────────────────
if (-not $Version) {
    $cargoToml = Get-Content (Join-Path $repoRoot "Cargo.toml") -Raw
    if ($cargoToml -match '(?ms)^\[workspace\.package\].*?^version\s*=\s*"(?<v>[^"]+)"') {
        $Version = $matches['v']
    } else {
        throw "无法从 Cargo.toml 解析版本号，请通过 -Version 显式指定。"
    }
}
Write-Host "=== MyWubi Velopack 打包 (v$Version) ===" -ForegroundColor Cyan
if (Test-Path -LiteralPath (Join-Path $releasesDir "MyWubi-$Version-full.nupkg")) {
    throw 'This output directory already contains this release version. Use a new -OutputDirectory to keep the existing artifacts and avoid mixing builds.'
}

if ($ReleaseTag) {
    if ($ReleaseTag -ine "V$Version") { throw "发布标签 $ReleaseTag 与打包版本 $Version 不匹配。" }
    $preflightArgs = @('--scope', $ReleaseScope, '--tag', $ReleaseTag)
    if ($PSBoundParameters.ContainsKey('PreviousAndroidCode')) {
        $preflightArgs += @('--previous-android-code', $PreviousAndroidCode)
    }
    & python (Join-Path $repoRoot 'scripts/release_preflight.py') @preflightArgs
    if ($LASTEXITCODE -ne 0) { throw '发布预检失败。修复并通过检查后再打包。' }
}

# ── 2. 校验 vpk 工具链 ─────────────────────────────────────
$vpk = Get-Command vpk -ErrorAction SilentlyContinue
if (-not $vpk) {
    Write-Host "未检测到 vpk，正在安装 Velopack CLI…" -ForegroundColor Yellow
    dotnet tool update -g vpk
    if ($LASTEXITCODE -ne 0) { throw "vpk 安装失败，请先安装 .NET SDK 8。" }
}

# ── 3. Build optional payload first, then compile its trust catalog into the light app.
if ($WithModels) { Write-Warning 'WithModels is deprecated. All packages are now unified; inference is a separate component.' }
if (-not $SkipBuild) {
    if (-not $ComponentCatalog) {
        if (-not $OnnxRuntime) { throw 'Provide -OnnxRuntime (1.31.1 x64) to build the independent CPU component, or -ComponentCatalog for previously built release components.' }
        & (Join-Path $repoRoot 'scripts/build_components.ps1') -Version $Version -OnnxRuntime $OnnxRuntime -OutputDirectory $releasesDir -Tag $ReleaseTag -WithVulkan:$WithVulkan
        $ComponentCatalog = Join-Path $releasesDir 'components.json'
    }
    $previousCatalog = $env:MYWUBI_COMPONENT_CATALOG
    try {
        $env:MYWUBI_COMPONENT_CATALOG = (Resolve-Path -LiteralPath $ComponentCatalog).Path
        Push-Location $repoRoot
        try {
            cargo build --release --locked -p settings -p im_engine -p tip_entry -p tip_manager
            if ($LASTEXITCODE -ne 0) { throw 'Application build failed' }
            cargo build --release --locked --target i686-pc-windows-msvc -p im_engine -p tip_entry
            if ($LASTEXITCODE -ne 0) { throw '32-bit input service build failed' }
        } finally { Pop-Location }
    } finally { $env:MYWUBI_COMPONENT_CATALOG = $previousCatalog }
}

# 校验关键产物存在
$settingsExe = Join-Path $targetDir "settings.exe"
$imEngineDll = Join-Path $targetDir "im_engine.dll"
$imEngineX86 = Join-Path $repoRoot "target\i686-pc-windows-msvc\release\im_engine.dll"
if (-not (Test-Path -LiteralPath $imEngineX86 -PathType Leaf)) { throw "Missing x86 input service: $imEngineX86" }
$skinEditorExe = Join-Path $targetDir "skin_editor.exe"
if (-not (Test-Path $skinEditorExe)) { throw "Missing skin_editor.exe; rebuild the settings package." }
if (-not (Test-Path $settingsExe)) { throw "找不到 $settingsExe，请先执行 cargo build --release。" }
if (-not (Test-Path $imEngineDll)) { throw "找不到 $imEngineDll，请先执行 cargo build --release。" }

# ── 4. 暂存产物到 packDir ──────────────────────────────────
Write-Host "暂存打包产物到 $stagingDir …" -ForegroundColor Green
$expectedStaging = [IO.Path]::GetFullPath((Join-Path $repoRoot 'target\velopack-staging'))
if ([IO.Path]::GetFullPath($stagingDir) -ne $expectedStaging) { throw 'Unexpected staging directory' }
if (Test-Path -LiteralPath $stagingDir) { Remove-Item -LiteralPath $stagingDir -Recurse -ErrorAction Stop }
New-Item -ItemType Directory -Force -Path $stagingDir | Out-Null

# 主二进制
Copy-Item $settingsExe $stagingDir -Force
Copy-Item $skinEditorExe $stagingDir -Force
Copy-Item $imEngineDll $stagingDir -Force
Copy-Item -LiteralPath $imEngineX86 -Destination (Join-Path $stagingDir 'im_engine_x86.dll')
Copy-Item -LiteralPath (Join-Path $targetDir 'tip_entry.dll') -Destination $stagingDir
Copy-Item -LiteralPath (Join-Path $targetDir 'tip_publish.exe') -Destination $stagingDir
Copy-Item -LiteralPath (Join-Path (Split-Path $imEngineX86) 'tip_entry.dll') -Destination (Join-Path $stagingDir 'tip_entry_x86.dll')
& (Join-Path $repoRoot 'scripts/write-tip-manifest.ps1') -Directory $stagingDir -Version $Version -SigningKey $EngineSigningKey
$publicFingerprint = (Get-FileHash -LiteralPath (Join-Path $stagingDir 'tip-engine.pub') -Algorithm SHA256).Hash
if ($publicFingerprint -ne '7601B497235947663A52A45C91D7D6FE0889B8060B5BD9E9BC5958D5E4F656FC') {
    throw '发布公钥与首次迁移使用的项目身份不一致。'
}
# Native inference libraries and model weights never enter the base application.
$embeddedCatalogFile = Join-Path $stagingDir 'components.json'
$probe = Start-Process -FilePath (Join-Path $stagingDir 'settings.exe') -ArgumentList '--component-catalog' -WindowStyle Hidden -Wait -PassThru -RedirectStandardOutput $embeddedCatalogFile
if ($probe.ExitCode -ne 0) { throw 'Unable to inspect embedded component catalog' }
$embeddedCatalog = @(Get-Content -LiteralPath $embeddedCatalogFile -Raw | ConvertFrom-Json)
if ($embeddedCatalog.Count -eq 0) { throw 'Release application has no trusted component catalog; rebuild with -ComponentCatalog' }
foreach ($component in $embeddedCatalog) {
    $archivePath = Join-Path $releasesDir $component.archive.path
    if (-not (Test-Path -LiteralPath $archivePath)) { throw "Missing independently distributed component: $archivePath" }
    if ((Get-Item -LiteralPath $archivePath).Length -ne $component.archive.bytes -or (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $component.archive.sha256) { throw 'Application catalog and component archive do not match' }
}

# 码表（项目根 tables/ 目录下的自带码表）
$tablesSrc = Join-Path $repoRoot "tables"
$tablesDst = Join-Path $stagingDir "tables"
New-Item -ItemType Directory -Force -Path $tablesDst | Out-Null
# Only distribute the bundled, licensed tables; never collect local custom tables.
foreach ($table in @('wubi86.dict', 'pinyin.dict', 'english.dict', 'README.md', 'sources.json')) {
    Copy-Item -LiteralPath (Join-Path $tablesSrc $table) -Destination $tablesDst -ErrorAction Stop
}
Copy-Item -LiteralPath (Join-Path $tablesSrc 'licenses') -Destination $tablesDst -Recurse -ErrorAction Stop
& (Join-Path $repoRoot 'scripts\copy-expression-bundle.ps1') -Destination (Join-Path $stagingDir 'expressions')

# 注：不打包默认 config.toml。settings.exe 首次启动时会通过
# config_path::resolve_config_path() 自动写入内置默认配置（便携模式优先，
# 回退 %APPDATA%\MyWubi\），避免覆盖用户已有配置。

# ── 5. 解析 CHANGELOG 作为 release notes ───────────────────
$releaseNotesFile = Join-Path $env:TEMP "mywubi-release-notes-$Version.md"
$changelogPath = Join-Path $repoRoot "CHANGELOG.md"
$notesWritten = $false
if (Test-Path $changelogPath) {
    $lines = Get-Content $changelogPath
    $startIndex = -1
    for ($i = 0; $i -lt $lines.Length; $i++) {
        if ($lines[$i].TrimStart() -match "^##\s+[Vv]$Version\s*$") { $startIndex = $i; break }
    }
    if ($startIndex -ge 0) {
        $notes = [System.Collections.ArrayList]@()
        for ($j = $startIndex + 1; $j -lt $lines.Length; $j++) {
            if ($lines[$j].TrimStart() -match "^##\s+") { break }
            $null = $notes.Add($lines[$j])
        }
        if ($notes.Count -gt 0) {
            ($notes -join "`n").Trim() | Out-File -FilePath $releaseNotesFile -Encoding utf8
            $notesWritten = $true
            Write-Host "已从 CHANGELOG 提取 V$Version 更新说明。" -ForegroundColor Green
        }
    }
}

# ── 6. vpk pack ────────────────────────────────────────────
Write-Host "执行 vpk pack …" -ForegroundColor Green
if (-not (Test-Path $releasesDir)) { New-Item -ItemType Directory -Force -Path $releasesDir | Out-Null }

# 安装完成提示文案：引导用户手动运行 settings.exe 安装输入法。
# 不由安装器自动调用 settings.exe（其嵌入 asInvoker 清单，安装器在非提升
# 上下文启动它虽不再报错，但 TIP 注册需要管理员权限会失败）。
$conclusionFile = Join-Path $env:TEMP "mywubi-inst-conclusion.txt"
@"
安装已完成！

首次安装请打开「MyWubi 设置」→「输入法管理」，以管理员身份重启设置，点击「安装输入法」。以后升级只需双击新版安装包。
"@ | Out-File -FilePath $conclusionFile -Encoding utf8

$vpkArgs = @(
    "pack",
    "--packId", "MyWubi",
    "--packVersion", $Version,
    "--packDir", $stagingDir,
    "--mainExe", "settings.exe",
    "--packTitle", "MyWubi",
    "--icon", (Join-Path $PSScriptRoot 'assets/branding/mywubi.ico'),
    "--packAuthors", "silevilence",
    "--outputDir", $releasesDir,
    "--instConclusion", $conclusionFile
)
if ($notesWritten) { $vpkArgs += @("--releaseNotes", $releaseNotesFile) }

& vpk @vpkArgs
if ($LASTEXITCODE -ne 0) { throw "vpk pack 失败 ($LASTEXITCODE)" }
& (Join-Path $repoRoot 'scripts/build-windows-setup.ps1') `
    -Setup (Join-Path $releasesDir 'MyWubi-win-Setup.exe') `
    -Package (Join-Path $releasesDir "MyWubi-$Version-full.nupkg") -Version $Version

# ── 7. 输出结果 ────────────────────────────────────────────
Write-Host ""
Write-Host "=== 打包完成 ===" -ForegroundColor Cyan
Get-ChildItem $releasesDir -File | Where-Object { $_.LastWriteTime -gt (Get-Date).AddMinutes(-5) } | ForEach-Object {
    $size = [math]::Round($_.Length / 1MB, 2)
    Write-Host ("  {0}  ({1} MB)" -f $_.Name, $size)
}
Write-Host ""
Write-Host "输出目录: $releasesDir" -ForegroundColor Green
Write-Host "Setup.exe 用于标准安装；*-Portable.zip 为绿色便携版；*.nupkg 为增量更新包。" -ForegroundColor Green
