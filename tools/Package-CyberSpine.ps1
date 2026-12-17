#requires -Version 7.0
[CmdletBinding(DefaultParameterSetName = 'Build')]
param(
    [Parameter(ParameterSetName = 'Verify', Mandatory)]
    [string] $VerifyDirectory,

    [Parameter(ParameterSetName = 'VerifyZip', Mandatory)]
    [string] $VerifyZip,

    [Parameter(ParameterSetName = 'Build')]
    [string] $DotNet = 'dotnet',

    [Parameter(ParameterSetName = 'Build')]
    [ValidatePattern('^[0-9a-f]{40}$')]
    [string] $PreviousPackageCommit
)

$ErrorActionPreference = 'Stop'
$invariantCulture = [Globalization.CultureInfo]::InvariantCulture
$versionFormat = "yyyy-MM-dd'T'HH:mm:sszzz"
$manifestPath = 'runtime/SHA256SUMS.txt'
$notesPath = '这个包的说明.txt'
$codexDirectory = 'runtime/codex'
$codexExecutable = "$codexDirectory/cyberspine-codex-app-server.exe"
# Match these pins to the verified OpenAI archive. This version exceeds the 0.178.0
# dialogue minimum. The local build also checks the isolated-tools handshake.
$codexTag = 'rust-v0.180.0-alpha.2'
$codexExecutableHash = '767505E219BA998D77089FF7A05C8B6003EABD807D9F5D7DC9C6DC79277F443F'
$codexLicenseHash = 'D17F227E4DF5DA1600391338865CE0F3055211760A36688F816941D58232D8DC'
$codexNoticeHash = '9D71575ECFD9A843FC1677B0EFB08053C6BA9FD686A0DE1A6F5382FD3C220915'
$codexConfigPath = "$codexDirectory/home/config.toml"
$codexConfig = @(
    'approval_policy = "on-request"'
    'sandbox_mode = "read-only"'
    'cli_auth_credentials_store = "file"'
    'skills.bundled.enabled = false'
)
$codexFiles = @($codexExecutable, $codexConfigPath, "$codexDirectory/LICENSE", "$codexDirectory/NOTICE")
$guiExecutables = @(
    'CyberSpine.exe'
    'runtime/CyberSpine.exe'
    'runtime/CyberSpineResident.exe'
    'runtime/cyberspine-tray.exe'
)
$requiredFiles = $guiExecutables + $codexFiles + @(
    'VERSION.txt'
    $notesPath
    $manifestPath
    'runtime/cyberspine_ui_bridge.dll'
    'runtime/CyberSpine.dll'
    'runtime/CyberSpine.deps.json'
    'runtime/CyberSpine.runtimeconfig.json'
    'runtime/coreclr.dll'
    'runtime/hostfxr.dll'
    'runtime/hostpolicy.dll'
    'runtime/Microsoft.WinUI.dll'
    'runtime/Microsoft.ui.xaml.dll'
    'runtime/Microsoft.UI.Xaml.Controls.pri'
    'runtime/Microsoft.WindowsAppRuntime.dll'
    'runtime/MainWindow.xbf'
    'runtime/CyberSpine.pri'
)

function Assert-PackageExecutable([string] $Path, [int] $Subsystem) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $reader = [IO.BinaryReader]::new($stream)
        if ($stream.Length -lt 64 -or $reader.ReadUInt16() -ne 0x5A4D) {
            throw "Missing DOS header in $Path"
        }
        $stream.Position = 0x3C
        $header = $reader.ReadUInt32()
        if ($header -lt 64 -or $header + 24 + 70 -gt $stream.Length) {
            throw "Invalid PE header offset in $Path"
        }
        $stream.Position = $header
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw "Expected an x64 Windows executable in $Path"
        }
        $stream.Position = $header + 20
        $optionalHeaderSize = $reader.ReadUInt16()
        $characteristics = $reader.ReadUInt16()
        if ($optionalHeaderSize -lt 112 -or $header + 24 + $optionalHeaderSize -gt $stream.Length -or
            ($characteristics -band 0x2002) -ne 2 -or $reader.ReadUInt16() -ne 0x20B) {
            throw "Expected a PE32+ executable in $Path"
        }
        $stream.Position = $header + 24 + 68
        if ($reader.ReadUInt16() -ne $Subsystem) {
            $expected = if ($Subsystem -eq 2) { 'GUI' } else { 'console' }
            throw "Expected the Windows $expected subsystem in $Path"
        }
    } finally {
        $stream.Dispose()
    }
}

function Assert-PackageEntryExtension([string] $RelativePath) {
    $extension = [IO.Path]::GetExtension($RelativePath.TrimEnd('/'))
    if ($extension -ieq '.pdb') { throw "Package contains a PDB: $RelativePath" }
    if ($extension -ieq '.zip') { throw "Package contains a nested ZIP: $RelativePath" }
}

function Get-PackageChecksums([string] $Directory) {
    $entries = Get-ChildItem -LiteralPath $Directory -Force -Recurse
    foreach ($entry in ($entries | Sort-Object FullName -CaseSensitive)) {
        $relative = [IO.Path]::GetRelativePath($Directory, $entry.FullName).Replace('\', '/')
        if (($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "Package contains a link or reparse point: $relative"
        }
        Assert-PackageEntryExtension $relative
        if ($entry.Name -ieq 'resident-image.txt') { throw "Package contains a resident override: $relative" }
        if (-not $entry.PSIsContainer -and $relative -cne $manifestPath) {
            $hash = (Get-FileHash -LiteralPath $entry.FullName -Algorithm SHA256).Hash
            "$hash  $relative"
        }
    }
}

function Get-ClientVersion([string] $Directory) {
    $assembly = Join-Path $Directory 'runtime/CyberSpine.dll'
    [Reflection.AssemblyName]::GetAssemblyName($assembly).Version.ToString(4)
}

function Assert-Package([string] $Directory) {
    $root = Get-Item -LiteralPath $Directory -Force
    if (-not $root.PSIsContainer -or ($root.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "Expected a package directory: $Directory"
    }
    $entries = @(Get-ChildItem -LiteralPath $Directory -Force)
    $expected = @('CyberSpine.exe', 'VERSION.txt', $notesPath, 'runtime')
    if ($entries.Count -ne $expected.Count -or (Compare-Object $expected $entries.Name -CaseSensitive) -or
        -not (Test-Path -LiteralPath (Join-Path $Directory 'runtime') -PathType Container)) {
        $actual = $entries.Name -join ', '
        throw "Package root must contain only [$($expected -join ', ')]. Found: [$actual]"
    }
    foreach ($file in $requiredFiles) {
        $path = Join-Path $Directory $file
        if (-not (Test-Path -LiteralPath $path -PathType Leaf) -or (Get-Item -LiteralPath $path -Force).Length -eq 0) {
            throw "Missing or empty package file: $file"
        }
    }
    $codexRoot = Join-Path $Directory $codexDirectory
    $codexEntries = @(
        Get-ChildItem -LiteralPath $codexRoot -Force -Recurse |
            ForEach-Object { [IO.Path]::GetRelativePath($Directory, $_.FullName).Replace('\', '/') }
    )
    $expectedCodexEntries = $codexFiles + @("$codexDirectory/home")
    if ($codexEntries.Count -ne $expectedCodexEntries.Count -or
        (Compare-Object $expectedCodexEntries $codexEntries -CaseSensitive)) {
        throw "Unexpected entries in $codexDirectory. Distribute only the Codex executable, clean config and license files."
    }
    $config = Get-Content -LiteralPath (Join-Path $Directory $codexConfigPath) -Raw
    if ($config.Replace("`r`n", "`n") -cne (($codexConfig -join "`n") + "`n")) {
        throw "Unexpected settings in $codexConfigPath."
    }
    $checksums = @(Get-PackageChecksums $Directory)
    foreach ($pin in @(
        "$codexExecutableHash  $codexExecutable"
        "$codexLicenseHash  $codexDirectory/LICENSE"
        "$codexNoticeHash  $codexDirectory/NOTICE"
    )) {
        if ($checksums -inotcontains $pin) {
            throw "Package requires the pinned Codex release $codexTag and its license files."
        }
    }
    $recorded = @(Get-Content -LiteralPath (Join-Path $Directory $manifestPath))
    if ($recorded.Count -ne $checksums.Count -or (Compare-Object $checksums $recorded -CaseSensitive)) {
        throw "Package contents do not match $manifestPath."
    }
    $notes = @(Get-Content -LiteralPath (Join-Path $Directory $notesPath) -Encoding utf8)
    if ($notes.Count -ne 4 -or $notes[0] -cnotmatch '^改动：\S' -or $notes[1] -cnotmatch '^建议验证：\S' -or
        $notes[2] -cnotmatch '^尚未验证：\S' -or $notes[3] -cnotmatch '^已知问题：\S') {
        throw "Expected four nonempty lines with the required labels in $notesPath."
    }
    $version = @(Get-Content -LiteralPath (Join-Path $Directory 'VERSION.txt'))
    $built = [DateTimeOffset]::MinValue
    if ($version.Count -notin 2, 3 -or $version[0] -cnotmatch '^commit=[0-9a-f]{40}$' -or
        $version[1] -cnotmatch '^built_bjt=(.+\+08:00)$' -or
        -not [DateTimeOffset]::TryParseExact(
            $Matches[1], $versionFormat, $invariantCulture, [Globalization.DateTimeStyles]::None, [ref] $built
        )) {
        throw 'Invalid VERSION.txt: expected a full Git commit and a valid Beijing build time (+08:00).'
    }
    if ($version.Count -eq 3 -and $version[2] -cne "version=$(Get-ClientVersion $Directory)") {
        throw 'Invalid VERSION.txt: product version must match the bundled WinUI assembly.'
    }
    foreach ($exe in $guiExecutables) {
        Assert-PackageExecutable (Join-Path $Directory $exe) 2
    }
    Assert-PackageExecutable (Join-Path $Directory $codexExecutable) 3
}

function Assert-PackageZip([string] $Path) {
    $directory = Join-Path ([IO.Path]::GetTempPath()) "cyberspine-verify-$([Guid]::NewGuid().ToString('N'))"
    $archive = [IO.Compression.ZipFile]::OpenRead($Path)
    try {
        foreach ($entry in $archive.Entries) {
            $name = $entry.FullName
            if ($name -match '^/|//|[\\:]|[. ](/|$)') {
                throw "ZIP entry must use a plain path relative to the package root: $name"
            }
            Assert-PackageEntryExtension $name
        }
        [IO.Compression.ZipFileExtensions]::ExtractToDirectory($archive, $directory)
        Assert-Package $directory
    } finally {
        $archive.Dispose()
        if (Test-Path -LiteralPath $directory) { Remove-Item -LiteralPath $directory -Recurse -Force }
    }
}

if ($PSCmdlet.ParameterSetName -eq 'VerifyZip') {
    $zip = (Get-Item -LiteralPath $VerifyZip -Force).FullName
    Assert-PackageZip $zip
    Write-Output "Package ZIP verified: $zip"
    return
}

if ($PSCmdlet.ParameterSetName -eq 'Verify') {
    $directory = (Get-Item -LiteralPath $VerifyDirectory -Force).FullName
    Assert-Package $directory
    Write-Output "Package verified: $directory"
    return
}

if (-not $IsWindows) { throw 'Build the CyberSpine ZIP on Windows with the x64 MSVC and .NET toolchains.' }

function Get-CleanRevision([string] $Repository) {
    $status = git -C $Repository status --porcelain
    if ($LASTEXITCODE -ne 0 -or $status) { throw 'Build from a clean Git checkout.' }
    $revision = git -C $Repository rev-parse HEAD
    if ($LASTEXITCODE -ne 0 -or $revision -cnotmatch '^[0-9a-f]{40}$') {
        throw 'Cannot resolve the build commit.'
    }
    $revision
}

function Get-PinnedCodexFile([string] $Url, [string] $Path, [string] $Sha256) {
    Invoke-WebRequest -Uri $Url -OutFile $Path
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ine $Sha256) {
        throw "SHA-256 mismatch for $Url"
    }
}

function Install-PackageCodex([string] $Directory) {
    $asset = 'codex-package-x86_64-pc-windows-msvc.tar.gz'
    $release = "https://github.com/openai/codex/releases/download/$codexTag"
    $source = "https://raw.githubusercontent.com/openai/codex/$codexTag"
    $work = Join-Path ([IO.Path]::GetTempPath()) "cyberspine-codex-$([Guid]::NewGuid().ToString('N'))"
    [void][IO.Directory]::CreateDirectory($work)
    try {
        $archive = Join-Path $work $asset
        Get-PinnedCodexFile "$release/$asset" $archive '3849e9835ebd3b7c59d33952386f205916d7763347bc4f14a87478096b041046'
        # The isolated dialogue only uses the native CLI and CyberSpine's own tools.
        tar -xzf $archive -C $work bin/codex.exe
        if ($LASTEXITCODE -ne 0) { throw 'Cannot extract the pinned Codex executable.' }

        $config = Join-Path $Directory $codexConfigPath
        [void][IO.Directory]::CreateDirectory((Split-Path -Parent $config))
        Move-Item -LiteralPath (Join-Path $work 'bin/codex.exe') -Destination (Join-Path $Directory $codexExecutable)
        Get-PinnedCodexFile "$source/LICENSE" (Join-Path $Directory "$codexDirectory/LICENSE") $codexLicenseHash
        Get-PinnedCodexFile "$source/NOTICE" (Join-Path $Directory "$codexDirectory/NOTICE") $codexNoticeHash
        Set-Content -LiteralPath $config -Value $codexConfig -Encoding utf8NoBOM
    } finally {
        Remove-Item -LiteralPath $work -Recurse -Force
    }
}

function Write-PackageZip([string] $Directory, [string] $Path, [DateTimeOffset] $BuildTime) {
    $archive = [IO.Compression.ZipFile]::Open($Path, 'Create')
    try {
        foreach ($file in (Get-ChildItem -LiteralPath $Directory -File -Force -Recurse)) {
            $relative = [IO.Path]::GetRelativePath($Directory, $file.FullName).Replace('\', '/')
            $entry = $archive.CreateEntry($relative, 'Optimal')
            $entry.LastWriteTime = $BuildTime
            $destination = $entry.Open()
            try {
                $source = $file.OpenRead()
                try {
                    $source.CopyTo($destination)
                } finally {
                    $source.Dispose()
                }
            } finally {
                $destination.Dispose()
            }
        }
    } finally {
        $archive.Dispose()
    }
}

function Assert-PackageCodexHandshake([string] $Directory, [string] $ScratchRoot) {
    $probeDir = Join-Path $ScratchRoot "cyberspine-probe-$([Guid]::NewGuid().ToString('N'))"
    [void][IO.Directory]::CreateDirectory($probeDir)
    try {
        Copy-Item -LiteralPath (Join-Path $Directory $codexDirectory) -Destination $probeDir -Recurse
        $codex = Join-Path $probeDir 'codex/cyberspine-codex-app-server.exe'
        python (Join-Path $PSScriptRoot 'probe-codex-app-server.py') --codex $codex --scratch-root $probeDir | Out-Host
        if ($LASTEXITCODE -ne 0) { throw 'The packaged Codex failed the dialogue handshake.' }
    } finally {
        Remove-Item -LiteralPath $probeDir -Recurse -Force
    }
}

function Publish-PackageZip([string] $TemporaryZip, [string] $Path) {
    [IO.File]::Move($TemporaryZip, $Path, $true)
    $directory = Split-Path -Parent $Path
    $newName = [IO.Path]::GetFileName($Path)
    try {
        # Reserve one of the three slots for this build, regardless of the clock.
        $expiredPackages = Get-ChildItem -LiteralPath $directory -File -Force |
            Where-Object {
                $_.Name -ine $newName -and $_.Name -cmatch '^CyberSpine-[0-9]{8}-[0-9]{4}\.zip$'
            } |
            Sort-Object Name -Descending |
            Select-Object -Skip 2
    } catch {
        throw "新包已保存到 '$Path'。清理旧包时无法读取目录 '$directory'。系统原因：$($_.Exception.Message)"
    }

    $failures = foreach ($oldPackage in $expiredPackages) {
        try {
            Remove-Item -LiteralPath $oldPackage.FullName -Force -ErrorAction Stop
        } catch {
            $reason = $_.Exception.GetBaseException()
            $description = switch ($reason.HResult) {
                0x80070020 { '文件正被其他程序占用。' }
                0x80070021 { '文件正被其他程序锁定。' }
                default { "系统原因：$($reason.Message)" }
            }
            "旧包 '$($oldPackage.FullName)' 没删掉。$description"
        }
    }
    if ($failures) {
        throw "新包已保存到 '$Path'，但旧包清理未完成。`n$($failures -join "`n")"
    }
    Write-Output $Path
}

$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$builds = Join-Path (Split-Path -Parent $repo) 'Builds'
$dist = Join-Path $builds 'CyberSpinePackages'
$cache = Join-Path $builds 'Cache'
[void][IO.Directory]::CreateDirectory($dist)
[void][IO.Directory]::CreateDirectory($cache)

# Serialize packaging against the same output and publish cache.
$lock = [IO.File]::Open((Join-Path $cache 'CyberSpinePackage.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
$stage = Join-Path $dist ".staging-$([Guid]::NewGuid().ToString('N'))"
$runtime = Join-Path $stage 'runtime'
$temporaryZip = "$stage.zip"
try {
    $revision = Get-CleanRevision $repo
    [void][IO.Directory]::CreateDirectory($runtime)
    & (Join-Path $repo 'clients/CyberSpine.WinUI/build.ps1') -PublishDirectory $runtime -DotNet $DotNet | Out-Host
    rustc --edition 2024 --target x86_64-pc-windows-msvc -C opt-level=s -C strip=symbols -C target-feature=+crt-static `
        (Join-Path $PSScriptRoot 'CyberSpineLauncher.rs') -o (Join-Path $stage 'CyberSpine.exe')
    if ($LASTEXITCODE -ne 0) { throw 'CyberSpine launcher build failed.' }
    Install-PackageCodex $stage
    if ((Get-CleanRevision $repo) -cne $revision) { throw 'HEAD changed during packaging.' }

    Get-ChildItem -LiteralPath $stage -File -Recurse -Force |
        Where-Object { $_.Extension -ieq '.pdb' } |
        Remove-Item -Force
    $now = [DateTimeOffset]::UtcNow.ToOffset([TimeSpan]::FromHours(8))
    $built = $now.ToString($versionFormat, $invariantCulture)
    $productVersion = Get-ClientVersion $stage
    Set-Content -LiteralPath (Join-Path $stage 'VERSION.txt') -Encoding utf8NoBOM `
        -Value "commit=$revision", "built_bjt=$built", "version=$productVersion"
    & (Join-Path $PSScriptRoot 'Write-WindowsPackageNotes.ps1') -Repository $repo -Revision $revision `
        -PreviousPackageCommit $PreviousPackageCommit -OutputPath (Join-Path $stage $notesPath)
    Set-Content -LiteralPath (Join-Path $stage $manifestPath) -Value @(Get-PackageChecksums $stage) -Encoding utf8NoBOM

    $stamp = $now.ToString('yyyyMMdd-HHmm', $invariantCulture)
    $zip = Join-Path $dist "CyberSpine-$stamp.zip"
    Write-PackageZip $stage $temporaryZip $now
    Assert-PackageZip $temporaryZip
    Assert-PackageCodexHandshake $stage $cache
    Publish-PackageZip $temporaryZip $zip
} finally {
    try {
        foreach ($item in @($stage, $temporaryZip)) {
            if (Test-Path -LiteralPath $item) { Remove-Item -LiteralPath $item -Recurse -Force }
        }
    } finally {
        $lock.Dispose()
    }
}
