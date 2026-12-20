param([switch]$Bench, [switch]$Big, [ValidateSet('release', 'measure')][string]$Profile = 'release')

$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}

$root = Split-Path -Parent $PSScriptRoot
$runs = 3
$timeoutMs = 1200000
$folders = @('flat_10k', 'flat_100k')
if ($Big) { $folders += @('mixed_1m', 'mixed_5m') }
$keys = @('entries', 'start_to_first_frame_ms', 'first_rows_ms', 'full_listing_ms', 'first_rows_worker_ms', 'full_listing_worker_ms', 'scroll_rows', 'scroll_frames', 'scroll_ms', 'software_frames', 'frame_period_ms', 'frame_interval_p50_ms', 'dropped_frames', 'frame_cpu_p50_ms', 'frame_cpu_p99_ms', 'input_to_frame_p50_ms', 'input_to_frame_max_ms', 'sort_ms', 'cold_first_rows_ms', 'cold_full_listing_ms', 'filter_key_p50_ms', 'filter_key_max_ms', 'index_ready_ms', 'index_wait_ms', 'index_files', 'search_key_p50_ms', 'search_key_max_ms', 'folder_search_key_p50_ms', 'folder_search_key_max_ms', 'private_listing_mb', 'private_indexed_mb')
$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
if (-not [IO.Path]::IsPathRooted($targetDir)) { $targetDir = Join-Path $root $targetDir }
$flit = Join-Path $targetDir "$Profile\flit.exe"
$gen = Join-Path $targetDir "$Profile\flit-gen.exe"
$testdata = Join-Path $targetDir 'testdata'
$outDir = Join-Path $targetDir 'metrics'
$report = Join-Path $outDir 'windows.md'

Push-Location $root
try {
    & cargo build --profile $Profile -p flit -p flit-gen
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }

    & $gen $testdata --all
    if ($LASTEXITCODE -ne 0) { throw "flit-gen failed ($LASTEXITCODE)" }
    if ($Big) {
        & $gen $testdata --mixed 1000000 --mixed 5000000
        if ($LASTEXITCODE -ne 0) { throw "flit-gen failed ($LASTEXITCODE)" }
    }

    $benchLines = @()
    if ($Bench) {
        & cargo bench -p flit-core --bench core -- --noplot | Tee-Object -Variable benchOut
        if ($LASTEXITCODE -ne 0) { throw "cargo bench failed ($LASTEXITCODE)" }
        $prev = ''
        foreach ($line in $benchOut) {
            if ($line -match '^(.*?)\s*time:\s*\[(.+)\]') {
                $name = $Matches[1].Trim()
                if (-not $name) { $name = $prev.Trim() }
                $benchLines += "| $name | $($Matches[2]) |"
            }
            if ($line.Trim()) { $prev = $line }
        }
    }
}
finally {
    Pop-Location
}

$outDir = (New-Item -ItemType Directory -Force $outDir).FullName

function Get-Median($values) {
    $nums = @($values | Where-Object { $null -ne $_ } | ForEach-Object { [double]$_ } | Sort-Object)
    if ($nums.Count -eq 0) { return $null }
    $mid = [int][math]::Floor($nums.Count / 2)
    if ($nums.Count % 2 -eq 0) { return ($nums[$mid - 1] + $nums[$mid]) / 2 }
    return $nums[$mid]
}

function Get-MetricSummary($samples) {
    $indexed = @($samples | Where-Object { $_.search_backend -ne 'Off' -and $null -ne $_.index_ready_ms })
    $searched = @($indexed | Where-Object { $_.search_totals.Count -gt 0 })
    $folderSearched = @($samples | Where-Object { $_.folder_search_totals.Count -gt 0 })
    $median = @{ runs = $samples.Count; index_runs = $indexed.Count; search_runs = $searched.Count; folder_search_runs = $folderSearched.Count }
    foreach ($k in $keys) {
        $source = switch -Wildcard ($k) {
            'index_*' { $indexed }
            'private_indexed_mb' { $indexed }
            'search_key_*' { $searched }
            'folder_search_key_*' { $folderSearched }
            default { $samples }
        }
        $median[$k] = Get-Median ($source | ForEach-Object { $_.$k })
    }
    return $median
}

$results = @{}
foreach ($folder in $folders) {
    $samples = @()
    for ($i = 1; $i -le $runs; $i++) {
        $json = Join-Path $outDir "$folder-$i.json"
        Remove-Item -LiteralPath $json -ErrorAction SilentlyContinue
        $dir = Join-Path $testdata $folder
        $profileDir = (New-Item -ItemType Directory -Path (Join-Path $outDir ([IO.Path]::GetRandomFileName()))).FullName
        Write-Host "flit --metrics $folder (run $i/$runs)"
        $start = [Diagnostics.ProcessStartInfo]::new($flit)
        $start.UseShellExecute = $false
        $start.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
        $start.EnvironmentVariables['FLIT_HIDDEN'] = '1'
        $start.EnvironmentVariables['LOCALAPPDATA'] = $profileDir
        $start.Arguments = '--metrics "' + $json + '" "' + $dir + '"'
        $p = [Diagnostics.Process]::Start($start)
        if (-not $p.WaitForExit($timeoutMs)) {
            $p.Kill()
            Write-Warning "$folder run $i timed out after $($timeoutMs / 1000) s, killed"
            continue
        }
        if (Test-Path -LiteralPath $json) {
            $samples += Get-Content -LiteralPath $json -Raw | ConvertFrom-Json
            if ((Split-Path -Parent (Resolve-Path -LiteralPath $profileDir).Path) -eq $outDir) {
                Remove-Item -LiteralPath $profileDir -Recurse -Force
            }
        }
        else {
            Write-Warning "$folder run $i exited ($($p.ExitCode)) without writing $json"
        }
    }
    $results[$folder] = Get-MetricSummary $samples
    if ($results[$folder].index_runs -lt $samples.Count) {
        Write-Warning "$folder indexing was disabled or timed out. Missing index and global search measurements were excluded."
    }
}

function Get-DiskInfo([string]$path) {
    try {
        $letter = (Split-Path -Qualifier $path).TrimEnd(':')
        $part = Get-Partition -DriveLetter $letter
        $disk = Get-PhysicalDisk | Where-Object { $_.DeviceId -eq [string]$part.DiskNumber } | Select-Object -First 1
        return "${letter}: $($disk.FriendlyName) ($($disk.MediaType), $($disk.BusType))"
    }
    catch {
        return "${path}: unknown ($($_.Exception.Message))"
    }
}

$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$cs = Get-CimInstance Win32_ComputerSystem
$os = Get-CimInstance Win32_OperatingSystem
$ubr = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -ErrorAction SilentlyContinue).UBR
$gpus = (Get-CimInstance Win32_VideoController | ForEach-Object {
        if ($_.CurrentRefreshRate) { "$($_.Name) ($($_.CurrentRefreshRate) Hz)" } else { $_.Name }
    }) -join ', '

function Format-Value($v) {
    if ($null -eq $v) { return 'n/a' }
    return ([double]$v).ToString('0.##', [Globalization.CultureInfo]::InvariantCulture)
}

function Test-Target($r, $key, $op, $limit) {
    $v = $r[$key]
    if ($null -eq $v) { return @('n/a', 'FAIL') }
    $ok = switch ($op) { 'lt' { $v -lt $limit } 'le' { $v -le $limit } 'eq' { $v -eq $limit } }
    return @((Format-Value $v), $(if ($ok) { 'PASS' } else { 'FAIL' }))
}

$r10 = $results['flat_10k']
$r100 = $results['flat_100k']
$rows = @(
    @('Start -> first frame (10k)', '< 150 ms', $r10, 'start_to_first_frame_ms', 'lt', 150),
    @('Start -> first frame (100k)', '< 150 ms', $r100, 'start_to_first_frame_ms', 'lt', 150),
    @('10k first rows on screen', '< 16 ms', $r10, 'first_rows_ms', 'lt', 16),
    @('10k full listing on screen', '< 50 ms', $r10, 'full_listing_ms', 'lt', 50),
    @('10k scroll dropped frames', '0', $r10, 'dropped_frames', 'eq', 0),
    @('100k scroll dropped frames', '0', $r100, 'dropped_frames', 'eq', 0)
)
foreach ($pair in @(@('10k', $r10), @('100k', $r100))) {
    $period = $pair[1]['frame_period_ms']
    $limit = if ($null -ne $period) { $period * 1.5 } else { 0 }
    $rows += , @("Input -> frame max ($($pair[0]))", "<= 1 frame (max <= 1.5 x period $(Format-Value $period) ms)", $pair[1], 'input_to_frame_max_ms', 'le', $limit)
}
$rows += , @('Sort 100k', '< 30 ms', $r100, 'sort_ms', 'lt', 30)

$md = New-Object System.Collections.Generic.List[string]
$md.Add('# Flit metrics')
$md.Add('')
$md.Add("Generated by ``scripts/metrics.ps1`` with profile ``$Profile`` on $(Get-Date -Format 'yyyy-MM-dd HH:mm'). Each scenario requested $runs runs. Medians include only completed measurements for each phase.")
$md.Add('')
$md.Add('## Capture mode')
$md.Add('')
$md.Add('The script sets `FLIT_HIDDEN=1`: the window is created at -32000,-32000 with `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` and shown with `SW_SHOWNOACTIVATE`, so it never appears on screen, in the taskbar or in Alt+Tab, and never takes focus. It is still a normal DWM-composed flip-model swapchain presenting with sync interval 1, so frame period, vsync pacing, dropped frames and input-to-frame latency are measured on the same present path as a visible window (`refresh_from_display` stays true and the frame interval p50 matches the display period).')
$md.Add('')
$md.Add('A truly windowless mode (no `ShowWindow`, an offscreen render target or a composition-free present) was rejected: without DWM composition there is no vsync, so frame intervals and dropped frames become meaningless and only CPU frame time would remain. What the hidden window cannot show: occlusion of a visible window by others, multi-monitor placement, and the cost of DWM composing a window that is actually on screen; those still need a manual run without `FLIT_HIDDEN`.')
$md.Add('')
$md.Add('## Hardware')
$md.Add('')
$md.Add('| Component | Value |')
$md.Add('|---|---|')
$md.Add("| CPU | $($cpu.Name.Trim()) |")
$md.Add("| Cores / threads | $($cpu.NumberOfCores) / $($cpu.NumberOfLogicalProcessors) |")
$md.Add("| RAM | $(Format-Value ($cs.TotalPhysicalMemory / 1GB)) GB |")
$md.Add("| GPU | $gpus |")
$md.Add("| OS | $($os.Caption) $($os.Version)$(if ($ubr) { ".$ubr" }) (build $($os.BuildNumber)) |")
$md.Add("| System disk | $(Get-DiskInfo $env:SystemDrive) |")
$md.Add("| Test data disk | $(Get-DiskInfo $testdata) |")
$md.Add('')
$md.Add('## Results vs targets')
$md.Add('')
$md.Add('| Metric | Target | Measured (ms or count) | Result |')
$md.Add('|---|---|---|---|')
foreach ($row in $rows) {
    $t = Test-Target $row[2] $row[3] $row[4] $row[5]
    $md.Add("| $($row[0]) | $($row[1]) | $($t[0]) | $($t[1]) |")
}
$md.Add('')
$md.Add('## Raw medians')
$md.Add('')
$md.Add('| Key | ' + ($folders -join ' | ') + ' |')
$md.Add('|---|' + (($folders | ForEach-Object { '---' }) -join '|') + '|')
foreach ($k in @('runs', 'index_runs', 'search_runs', 'folder_search_runs') + $keys) {
    $md.Add("| $k | " + (($folders | ForEach-Object { Format-Value $results[$_][$k] }) -join ' | ') + ' |')
}
if ($benchLines.Count -gt 0) {
    $md.Add('')
    $md.Add('## flit-core benchmarks (criterion, low / estimate / high)')
    $md.Add('')
    $md.Add('| Benchmark | Time |')
    $md.Add('|---|---|')
    foreach ($b in $benchLines) { $md.Add($b) }
}

New-Item -ItemType Directory -Force (Split-Path -Parent $report) | Out-Null
[System.IO.File]::WriteAllLines($report, $md, (New-Object System.Text.UTF8Encoding $false))
Write-Host "wrote $report"
Write-Host ($md -join "`n")
