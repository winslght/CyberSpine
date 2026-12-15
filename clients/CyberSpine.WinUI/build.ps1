[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string] $ResidentImage,
    [string] $DotNet = 'dotnet',
    [switch] $Launch
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath "$PSScriptRoot/../..").Path
$project = Join-Path $PSScriptRoot 'CyberSpine.WinUI.csproj'
$builds = Join-Path (Split-Path -Parent $repo) 'Builds'
$output = Join-Path $builds 'WinUI3'
$bridgeBuild = Join-Path $builds 'Cache/WinUI3Bridge'
$dotnetArtifacts = Join-Path $builds 'Cache/DotNet'
$resident = Get-Item -LiteralPath $ResidentImage
if ($resident.PSIsContainer -or $resident.Name -cne 'cyberspine.exe' -or
    $resident.FullName -notmatch '^[A-Za-z]:\\') {
    throw 'Specify the full executable path of the trusted local Rust resident.'
}

Push-Location -LiteralPath $repo
try {
    cargo build --locked --release -p cyberspine-ui-bridge --target x86_64-pc-windows-msvc --target-dir $bridgeBuild
    if ($LASTEXITCODE) { throw 'Rust bridge build failed.' }

    & $DotNet build $project -c Release -p:Platform=x64 -p:RestoreLockedMode=true --artifacts-path $dotnetArtifacts -o $output
    if ($LASTEXITCODE) { throw 'WinUI build failed.' }

    $bridgeDll = Join-Path $bridgeBuild 'x86_64-pc-windows-msvc/release/cyberspine_ui_bridge.dll'
    Copy-Item -LiteralPath $bridgeDll -Destination $output
    Set-Content -LiteralPath (Join-Path $output 'resident-image.txt') -Value $resident.FullName -Encoding utf8NoBOM
    $exe = Join-Path $output 'CyberSpine.WinUI.exe'
    Write-Output $exe
    if ($Launch) { Start-Process -FilePath $exe }
} finally {
    Pop-Location
}
