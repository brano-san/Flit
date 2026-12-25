$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$flow = Get-Content -Raw -LiteralPath (Join-Path $root '.github/workflows/ci.yml')
$recipe = Get-Content -Raw -LiteralPath (Join-Path $root 'packaging/windows/flit.iss')
function Test-FlitInstallerContract([string]$spec) {
    foreach ($required in @('PrivilegesRequired=lowest','ArchitecturesAllowed=x64compatible','{localappdata}\Programs\Flit','{userprograms}\Flit','{userdesktop}\Flit','Flags: unchecked','UninstallDisplayIcon={app}\flit.exe','--unregister')) {
        if (-not $spec.Contains($required)) { return $false }
    }
    $files = [regex]::Match($spec, '(?ims)^\[Files\]\s*(.*?)(?=^\[|\z)').Groups[1].Value
    foreach ($source in @('target\dist\flit.exe','target\dist\flit-indexd.exe','LICENSE','THIRD-PARTY.md','packaging\licenses\UnRAR.txt','README.md')) {
        $path = [regex]::Escape("..\..\$source")
        if ($files -notmatch ('(?im)^Source:\s*"' + $path + '";\s*DestDir:\s*"\{app\}"(?:;|$)')) { return $false }
    }
    return $spec -notmatch '(?im)^\s*(\[Registry\]|\[UninstallDelete\]|PrivilegesRequired=admin|.*\{commonstartup\}|.*\{userstartup\})'
}
if (-not (Test-FlitInstallerContract $recipe)) { throw 'Unexpected installation scope or payload' }
$withoutApp = $recipe -replace '(?im)^Source: "[^"]*\\flit\.exe";.*$', ''
foreach ($broken in @($withoutApp, $recipe.Replace('flit-indexd.exe','missing'), $recipe.Replace('UnRAR.txt','missing'), $recipe.Replace('lowest','admin'), $recipe.Replace('Flags: unchecked',''), ($recipe + "`n[Registry]"))) {
    if (Test-FlitInstallerContract $broken) { throw 'Invalid installer definition accepted' }
}
$archive = ($flow -split "`n" | Where-Object { $_ -match 'Compress-Archive' })
$package = Get-Content -Raw -LiteralPath (Join-Path $root 'scripts/package-msix.ps1')
foreach ($notice in @('LICENSE', 'THIRD-PARTY.md', 'packaging/licenses/UnRAR.txt')) {
    if (-not "$archive".Contains($notice) -or -not $package.Contains("'$notice'")) { throw "The Windows ZIP or MSIX lacks $notice" }
}
if ($flow -notmatch 'flit\.iss' -or $flow -notmatch 'target/packages/flit-\*\.exe' -or $flow -notmatch 'target/packages/flit-\*\.zip') { throw 'Missing Windows release artifact' }
$manifest = ($flow -split "`n" | Where-Object { $_ -match 'flit-sign manifest' })
if (-not $manifest -or $manifest -match '\.exe' -or $manifest -notmatch '\*\.zip \*\.tar\.gz') { throw 'Unexpected auto-update payload' }
if (($flow -split "`n" | Where-Object { $_ -match 'gh release (upload|create)' -and $_ -match '\*\.exe' } | Measure-Object).Count -ne 2) { throw 'Missing installer upload' }
function Test-FlitReleaseContract([string]$workflow) {
    $release = [regex]::Match($workflow, '(?ms)^  release:\s.*').Value
    $steps = $release -split '(?m)^      - '
    $signing = @($steps | Where-Object { $_.Contains('secrets.FLIT_UPDATE_KEY') })
    $create = @($release -split "`n" | Where-Object { $_.Contains('gh release create') })
    $mutable = @([regex]::Matches($workflow, '(?m)uses:\s*(\S+)') | ForEach-Object { $_.Groups[1].Value } | Where-Object { $_ -notmatch '^actions/|@[0-9a-f]{40}$' })
    $publish = @($steps | Where-Object { $_.Contains('gh release edit') })
    return $signing.Count -eq 1 -and $signing[0] -notmatch '(?m)\bcargo\b|exit 0' -and $signing[0] -match '-z "\$FLIT_UPDATE_KEY"[^\n]*\n[^\n]*\n\s*exit 1\s' -and
        $signing[0].Contains('gh release upload "$GITHUB_REF_NAME" latest.json') -and
        $release.Contains('persist-credentials: false') -and $create.Count -eq 1 -and $create[0].Contains('--draft ') -and
        $publish.Count -eq 1 -and $publish[0].Contains('"$GITHUB_REF_NAME" --draft=false') -and $publish[0] -match "(?m)^\s*if: steps\.release\.outputs\.created == 'true'\s*$" -and
        $release.IndexOf($publish[0]) -gt $release.IndexOf($signing[0]) -and $mutable.Count -eq 0
}
if (-not (Test-FlitReleaseContract $flow)) { throw 'The release job can expose the update key, publish before the update manifest, or run an unpinned action' }
foreach ($broken in @($flow.Replace(' --draft ', ' '), $flow.Replace('target/ci/flit-sign manifest', 'cargo run -p flit-sign -- manifest'), $flow.Replace('persist-credentials: false', 'persist-credentials: true'), $flow.Replace('--draft=false', ''), $flow.Replace("if: steps.release.outputs.created == 'true'", ''), ($flow -replace '(No FLIT_UPDATE_KEY[^\n]*\n\s*exit) 1', '$1'), ($flow -replace 'rust-cache@[0-9a-f]{40}', 'rust-cache@v2'))) {
    if (Test-FlitReleaseContract $broken) { throw 'Invalid release job accepted' }
}
'Installer contract OK'
