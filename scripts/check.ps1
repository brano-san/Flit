$ErrorActionPreference = 'Stop'
$failed = $false

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    & cargo fmt --all --check
    $failed = $failed -or ($LASTEXITCODE -ne 0)
    & cargo run -p xtask --locked
    $failed = $failed -or ($LASTEXITCODE -ne 0)
    if (Get-Command cargo-deny -ErrorAction SilentlyContinue) {
        & cargo deny --all-features --locked check -D license-exception-not-encountered
        $failed = $failed -or ($LASTEXITCODE -ne 0)
    }
    else {
        Write-Warning 'cargo-deny is not installed: licenses, sources and advisories are not checked'
    }
    & cargo clippy --workspace --all-targets -- -D warnings
    $failed = $failed -or ($LASTEXITCODE -ne 0)
    & cargo test --workspace -- --test-threads=2
    $failed = $failed -or ($LASTEXITCODE -ne 0)
    & cargo test --manifest-path fuzz/Cargo.toml --locked --lib -- --test-threads=2
    $failed = $failed -or ($LASTEXITCODE -ne 0)
    & ./crates/flit/test/installer.ps1
}
finally {
    Pop-Location
}

exit ([int]$failed)
