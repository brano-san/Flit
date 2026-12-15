param([ValidateSet('flit', 'flit-core')][string[]]$Crates = @('flit-core', 'flit'))

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$scratch = Join-Path $target 'debug/build'
$env:OUT_DIR = (New-Item -ItemType Directory -Path (Join-Path $scratch ([IO.Path]::GetRandomFileName()))).FullName
$env:CARGO_PKG_VERSION = 'test'
$env:CARGO_CFG_TARGET_OS = 'windows'
$env:CARGO_CFG_TARGET_ENV = 'msvc'
$env:FLIT_WSL_AGENT_X64 = $null
$env:FLIT_WSL_AGENT_ARM64 = $null
foreach ($crate in $Crates) {
    $current = Join-Path $root "crates/$crate"
    $script = Join-Path $env:OUT_DIR "$crate.exe"
    $previous = Join-Path $env:OUT_DIR "removed/crates/$crate"
    $env:CARGO_MANIFEST_DIR = $previous
    $deps = @()
    if ($crate -eq 'flit') {
        $artifacts = & cargo build --locked --manifest-path (Join-Path $root 'Cargo.toml') -p flate2 --message-format=json-render-diagnostics
        if ($LASTEXITCODE) { throw 'Cannot build flate2 for the resource test' }
        $libraries = $artifacts | ForEach-Object { ($_ | ConvertFrom-Json).filenames } | Where-Object { $_ -like '*.rlib' }
        $flate2 = $libraries | Where-Object { (Split-Path -Leaf $_) -like 'libflate2*.rlib' }
        if (@($flate2).Count -ne 1) { throw 'Expected a single flate2 library' }
        $deps = @('--extern',"flate2=$flate2")
        foreach ($dir in ($libraries | Split-Path -Parent | Sort-Object -Unique)) {
            $deps += @('-L',"dependency=$dir")
        }
    }
    & rustc --edition=2021 (Join-Path $current 'build.rs') @deps -o $script
    if ($LASTEXITCODE) { throw "Cannot compile $crate build script" }
    $env:CARGO_MANIFEST_DIR = $current
    $output = & $script
    if ($LASTEXITCODE -or ($output -match [regex]::Escape($previous))) { throw "$crate used the previous workspace" }
    $inputs = $output | Where-Object { $_ -like 'cargo:rerun-if-changed=*' } | ForEach-Object { [IO.Path]::GetFullPath($_.Split('=', 2)[1]) }
    if ($crate -eq 'flit-core') {
        if (-not (Test-Path (Join-Path $env:OUT_DIR 'strings.rs'))) { throw 'Missing catalogs' }
        if ($inputs -notcontains (Join-Path $current 'lang')) { throw 'Missing catalog directory dependency' }
    } else {
        foreach ($name in 'flit-platform-linux','flit-platform','flit-core','flit-proto','flit-search') {
            $dir = Join-Path $root "crates\$name"
            if ($inputs -contains $dir) { throw "Tests and benchmarks in $name invalidate the agent" }
            foreach ($part in 'src','Cargo.toml') {
                if ($inputs -notcontains (Join-Path $dir $part)) { throw "Missing agent dependency $name/$part" }
            }
        }
        foreach ($part in 'crates\flit-core\build.rs','crates\flit-core\lang','Cargo.toml','Cargo.lock','.cargo\config.toml') {
            if ($inputs -notcontains (Join-Path $root $part)) { throw "Missing agent dependency $part" }
        }
        $agent = Join-Path $target 'wsl-agent/x86_64-unknown-linux-musl/wsl-agent/flit-wsl-agent'
        $hash = (Get-FileHash -LiteralPath $agent -Algorithm SHA256).Hash
        $id = $hash.Substring(0, 16).ToLowerInvariant()
        $images = Get-Content -Raw -LiteralPath (Join-Path $env:OUT_DIR 'wsl_agent.rs')
        if ($images -notmatch "x64: Some.*test-$id" -or -not (Test-Path (Join-Path $env:OUT_DIR 'flit.res'))) { throw 'Missing or stale Windows resources' }
        $file = [IO.File]::OpenRead((Join-Path $env:OUT_DIR 'agent-x64.gz'))
        $gzip = [IO.Compression.GZipStream]::new($file, [IO.Compression.CompressionMode]::Decompress)
        try {
            if ((Get-FileHash -InputStream $gzip -Algorithm SHA256).Hash -ne $hash) { throw 'Packed agent differs from the original' }
        } finally {
            $gzip.Dispose()
        }
    }
    "$crate used the current workspace"
}
