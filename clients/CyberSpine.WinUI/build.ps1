[CmdletBinding()]
param(
    [string] $ResidentImage,
    [string] $DotNet = 'dotnet',
    [switch] $Launch,
    [string] $PublishDirectory
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath "$PSScriptRoot/../..").Path
$project = Join-Path $PSScriptRoot 'CyberSpine.WinUI.csproj'
$builds = Join-Path (Split-Path -Parent $repo) 'Builds'
$output = Join-Path $builds 'WinUI3'
$rustBuild = Join-Path $builds 'Cache/WinUI3Rust'
$dotnetArtifacts = Join-Path $builds 'Cache/DotNet'
$residentName = 'CyberSpineResident.exe'
$publish = $PSBoundParameters.ContainsKey('PublishDirectory')
if ($publish) {
    if ($Launch -or $PSBoundParameters.ContainsKey('ResidentImage')) {
        throw 'PublishDirectory cannot be used with Launch or ResidentImage.'
    }
    $output = (Get-Item -LiteralPath $PublishDirectory).FullName
    if (-not (Test-Path -LiteralPath $output -PathType Container) -or
        (Get-ChildItem -LiteralPath $output -Force)) {
        throw 'PublishDirectory must be an existing, empty directory.'
    }
    $dotnetArtifacts = Join-Path $builds 'Cache/DotNetPackage'
}

$configuredResident = $null
if ($PSBoundParameters.ContainsKey('ResidentImage')) {
    $configuredResident = Get-Item -LiteralPath $ResidentImage
    if ($configuredResident.PSIsContainer -or $configuredResident.Name -cne $residentName -or
        $configuredResident.FullName -notmatch '^[A-Za-z]:\\') {
        throw 'Specify the full executable path of the trusted local Rust resident.'
    }
}

Push-Location -LiteralPath $repo
try {
    cargo build --locked --release -p cyberspine-app -p cyberspine-ui-bridge --features cyberspine-app/desktop-entry --target x86_64-pc-windows-msvc --target-dir $rustBuild
    if ($LASTEXITCODE) { throw 'Rust resident or bridge build failed.' }
    cargo build --locked --release --manifest-path crates/cyberspine-tray/Cargo.toml --target x86_64-pc-windows-msvc --target-dir $rustBuild
    if ($LASTEXITCODE) { throw 'Rust tray build failed.' }

    $rustOutput = Join-Path $rustBuild 'x86_64-pc-windows-msvc/release'
    $resident = Join-Path $rustOutput $residentName
    $tray = Join-Path $rustOutput 'cyberspine-tray.exe'
    $residentHash = (Get-FileHash -LiteralPath $resident -Algorithm SHA256).Hash
    $trayHash = (Get-FileHash -LiteralPath $tray -Algorithm SHA256).Hash

    # Clear the pre-R1 resident before MSBuild writes the apphost at the same path
    # on case-insensitive filesystems.
    if (Test-Path -LiteralPath $output -PathType Container) {
        Get-ChildItem -LiteralPath $output -File -Filter 'cyberspine.exe' |
            Where-Object { $_.Name -ceq 'cyberspine.exe' } |
            ForEach-Object { Remove-Item -LiteralPath $_.FullName }
    }

    $dotnetArguments = @(
        $project, '-c', 'Release', '-p:Platform=x64', '-p:RestoreLockedMode=true',
        "-p:ResidentSha256=$residentHash", "-p:TraySha256=$trayHash",
        '--artifacts-path', $dotnetArtifacts, '-o', $output
    )
    if ($publish) {
        & $DotNet publish @dotnetArguments -p:CyberSpinePackage=true
    } else {
        & $DotNet build @dotnetArguments
    }
    if ($LASTEXITCODE) { throw 'WinUI build or publish failed.' }

    $bridgeDll = Join-Path $rustOutput 'cyberspine_ui_bridge.dll'
    Copy-Item -LiteralPath $bridgeDll, $resident, $tray -Destination $output
    if ($publish -and (
        (Get-FileHash -LiteralPath (Join-Path $output $residentName) -Algorithm SHA256).Hash -cne $residentHash -or
        (Get-FileHash -LiteralPath (Join-Path $output 'cyberspine-tray.exe') -Algorithm SHA256).Hash -cne $trayHash
    )) {
        throw 'Published resident or tray differs from the image paired with WinUI.'
    }
    $legacyWinUi = @(
        'CyberSpine.WinUI.exe', 'CyberSpine.WinUI.dll', 'CyberSpine.WinUI.deps.json',
        'CyberSpine.WinUI.runtimeconfig.json', 'CyberSpine.WinUI.pdb'
    )
    Get-ChildItem -LiteralPath $output -File |
        Where-Object { $legacyWinUi -ccontains $_.Name } |
        ForEach-Object { Remove-Item -LiteralPath $_.FullName }
    if ($null -ne $configuredResident) {
        Set-Content -LiteralPath (Join-Path $output 'resident-image.txt') -Value $configuredResident.FullName -Encoding utf8NoBOM
    }
    $exe = Join-Path $output 'CyberSpine.exe'
    Write-Output $exe
    if ($Launch) { Start-Process -FilePath $exe }
} finally {
    Pop-Location
}
