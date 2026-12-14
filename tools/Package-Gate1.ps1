[CmdletBinding()]
param(
    [string]$VerifyDirectory,
    [switch]$CheckManifest
)

$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$target = 'x86_64-pc-windows-msvc'
$artifacts = @(
    @{ Manifest = 'Cargo.toml'; Package = 'cyberspine-app'; Binary = 'cyberspine'; Features = @('--features', 'desktop-entry') }
    @{ Manifest = 'crates/cyberspine-tray/Cargo.toml'; Package = 'cyberspine-tray'; Binary = 'cyberspine-tray'; Features = @() }
    @{ Manifest = 'crates/cyberspine-ui/host/Cargo.toml'; Package = 'cyberspine-ui-preview'; Binary = 'cyberspine-ui-preview'; Features = @() }
)
$expected = @($artifacts | ForEach-Object { "$($_.Binary).exe" })

function Assert-GuiExecutable([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $reader = [IO.BinaryReader]::new($stream)
        if ($reader.ReadUInt16() -ne 0x5A4D) { throw "Missing DOS header in $Path" }
        $stream.Position = 0x3C
        $header = $reader.ReadUInt32()
        $stream.Position = $header
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw "Expected an x64 Windows executable in $Path"
        }
        $stream.Position = $header + 24
        if ($reader.ReadUInt16() -ne 0x20B) { throw "Expected a PE32+ header in $Path" }
        $stream.Position = $header + 24 + 68
        if ($reader.ReadUInt16() -ne 2) { throw "Expected the Windows GUI subsystem in $Path" }
    } finally {
        $stream.Dispose()
    }
}

function Assert-Package([string]$Directory) {
    $actual = @(Get-ChildItem -LiteralPath $Directory -Force | ForEach-Object { $_.Name })
    if (Compare-Object ($expected + 'VERSION.txt') $actual -CaseSensitive) {
        throw "Package must contain exactly $($expected -join ', ') and VERSION.txt"
    }
    $lines = @(Get-Content -LiteralPath (Join-Path $Directory 'VERSION.txt'))
    if ($lines.Count -ne 2 -or $lines[0] -cnotmatch '^commit=[0-9a-f]{7,40}$' -or
        $lines[1] -cnotmatch '^built_utc=\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{7}Z$') {
        throw 'Invalid VERSION.txt'
    }
    foreach ($exe in $expected) {
        Assert-GuiExecutable (Join-Path $Directory $exe)
    }
}

if ($VerifyDirectory) {
    Assert-Package (Get-Item -LiteralPath $VerifyDirectory).FullName
    return
}

if ($CheckManifest) {
    foreach ($artifact in $artifacts) {
        $manifest = Join-Path $root $artifact.Manifest
        $metadata = cargo metadata --locked --no-deps --format-version 1 --manifest-path $manifest
        if ($LASTEXITCODE -ne 0) { throw "Cannot read Cargo metadata for $($artifact.Package)" }
        $package = @((($metadata -join "`n") | ConvertFrom-Json).packages |
            Where-Object { $_.name -ceq $artifact.Package })
        $binary = @($package.targets | Where-Object { $_.kind -contains 'bin' -and $_.name -ceq $artifact.Binary })
        if ($package.Count -ne 1 -or $binary.Count -ne 1) {
            throw "Missing expected entry point $($artifact.Binary) in $($artifact.Manifest)"
        }
    }
    return
}

if ($env:OS -ne 'Windows_NT') { throw 'Build the Gate 1 package on the Windows PC with the Rust MSVC toolchain.' }

$status = git -C $root status --porcelain --untracked-files=no
if ($LASTEXITCODE -ne 0 -or $status) { throw 'Commit tracked changes before building a fixed version.' }
$revision = git -C $root rev-parse HEAD
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve the build revision.' }
$commit = git -C $root rev-parse --short=12 $revision
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve the short build revision.' }
$build = Join-Path $root "target/gate1/$commit"
$previousFlags = $env:CARGO_ENCODED_RUSTFLAGS
try {
    # Link the C runtime into the package. The PC that opens it needs no build environment.
    $env:CARGO_ENCODED_RUSTFLAGS = "-C$([char]31)target-feature=+crt-static"
    foreach ($artifact in $artifacts) {
        $manifest = Join-Path $root $artifact.Manifest
        $features = $artifact.Features
        $buildArgs = @(
            'build', '--release', '--locked', '--target', $target, '--target-dir', $build,
            '--manifest-path', $manifest, '-p', $artifact.Package, '--bin', $artifact.Binary
        )
        cargo @buildArgs @features
        if ($LASTEXITCODE -ne 0) { throw "Build failed for $($artifact.Binary)" }
    }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previousFlags
}
$afterBuild = git -C $root rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $afterBuild -cne $revision) { throw 'HEAD changed during the build.' }
$status = git -C $root status --porcelain --untracked-files=no
if ($LASTEXITCODE -ne 0 -or $status) { throw 'Tracked files changed during the build.' }

$now = [DateTime]::UtcNow
$stamp = $now.ToString('yyyyMMddTHHmmssfffffffZ', [Globalization.CultureInfo]::InvariantCulture)
$distRoot = Join-Path $root 'dist'
$dist = Join-Path $distRoot "CyberSpine-$commit-$stamp"
$stage = Join-Path $distRoot ".staging-$([Guid]::NewGuid().ToString('N'))"
[void][IO.Directory]::CreateDirectory($stage)
try {
    foreach ($exe in $expected) {
        Copy-Item -LiteralPath (Join-Path $build "$target/release/$exe") -Destination $stage
    }
    $builtUtc = $now.ToString('o', [Globalization.CultureInfo]::InvariantCulture)
    [IO.File]::WriteAllLines((Join-Path $stage 'VERSION.txt'), @("commit=$commit", "built_utc=$builtUtc"))
    Assert-Package $stage
    [IO.Directory]::Move($stage, $dist)
} finally {
    if (Test-Path -LiteralPath $stage) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
Write-Output $dist
