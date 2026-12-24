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
$manifest = ($flow -split "`n" | Where-Object { $_ -match 'flit-sign -- manifest' })
if (-not $manifest -or $manifest -match '\.exe' -or $manifest -notmatch '\*\.zip \*\.tar\.gz') { throw 'Unexpected auto-update payload' }
if (($flow -split "`n" | Where-Object { $_ -match 'gh release (upload|create)' -and $_ -match '\*\.exe' } | Measure-Object).Count -ne 2) { throw 'Missing installer upload' }
'Installer contract OK'
