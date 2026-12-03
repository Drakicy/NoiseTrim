$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Cargo {
    param([string[]] $Arguments)
    & cargo.exe @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "Cargo exited with code $LASTEXITCODE"
    }
}

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$target = 'x86_64-pc-windows-msvc'
$previousRustFlags = $env:RUSTFLAGS
$previousBundleLicenses = $env:NOISETRIM_BUNDLE_LICENSES

Push-Location $repo
try {
    $manifest = Get-Content -Raw 'Cargo.toml'
    if ($manifest -notmatch '(?m)^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"\s*$') {
        throw 'Set a stable major.minor.patch version in Cargo.toml before packaging NoiseTrim.'
    }
    $version = $Matches[1]
    New-Item -ItemType Directory -Force 'dist' | Out-Null
    Invoke-Cargo @('about', 'generate', '--fail', '--locked', '--target', $target,
        '-o', 'dist/THIRD-PARTY-NOTICES.txt', 'scripts/notices.hbs')

    $env:NOISETRIM_BUNDLE_LICENSES = '1'
    $env:RUSTFLAGS = "$previousRustFlags -C target-feature=+crt-static".Trim()
    $targetDir = Join-Path $repo 'target'
    Invoke-Cargo @('build', '--release', '--locked', '--target', $target,
        '--target-dir', $targetDir, '--bin', 'noisetrim')
    $exe = "dist/noisetrim-$version-windows-x64.exe"
    Copy-Item (Join-Path $targetDir "$target/release/noisetrim.exe") $exe -Force
    Get-Item -LiteralPath $exe
} finally {
    $env:RUSTFLAGS = $previousRustFlags
    $env:NOISETRIM_BUNDLE_LICENSES = $previousBundleLicenses
    Pop-Location
}
