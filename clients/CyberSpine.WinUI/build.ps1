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
$output = Join-Path $repo 'target/winui3'
$resident = Get-Item -LiteralPath $ResidentImage
if ($resident.PSIsContainer -or $resident.Name -cne 'cyberspine.exe' -or
    $resident.FullName -notmatch '^[A-Za-z]:\\') {
    throw 'Specify the full executable path of the trusted local Rust resident.'
}

Push-Location -LiteralPath $repo
try {
    cargo build --locked --release -p cyberspine-ui-bridge --target x86_64-pc-windows-msvc --target-dir target
    if ($LASTEXITCODE) { throw 'Rust bridge build failed.' }

    & $DotNet build $project -c Release -p:Platform=x64 -p:RestoreLockedMode=true -o $output
    if ($LASTEXITCODE) { throw 'WinUI build failed.' }

    Copy-Item -LiteralPath 'target/x86_64-pc-windows-msvc/release/cyberspine_ui_bridge.dll' -Destination $output
    Set-Content -LiteralPath (Join-Path $output 'resident-image.txt') -Value $resident.FullName -Encoding utf8NoBOM
    $exe = Join-Path $output 'CyberSpine.WinUI.exe'
    Write-Output $exe
    if ($Launch) { Start-Process -FilePath $exe }
} finally {
    Pop-Location
}
