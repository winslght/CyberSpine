#requires -Version 7.0
$ErrorActionPreference = 'Stop'

# Load the publish step without building WinUI or accessing the real package directory.
$scriptPath = Join-Path $PSScriptRoot '../Package-CyberSpine.ps1'
$parseErrors = $null
$packaging = [System.Management.Automation.Language.Parser]::ParseFile($scriptPath, [ref] $null, [ref] $parseErrors)
if ($parseErrors) { throw ($parseErrors -join "`n") }
$publish = $packaging.Find({
    param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -ceq 'Publish-PackageZip'
}, $false)
if (-not $publish) { throw 'The package publish step was not found.' }
. ([scriptblock]::Create($publish.Extent.Text))

function New-TestPackageDirectory([string] $Name, [string[]] $OldStamps) {
    $directory = Join-Path $root $Name
    [void][IO.Directory]::CreateDirectory($directory)
    foreach ($stamp in $OldStamps) {
        Set-Content -LiteralPath (Join-Path $directory "CyberSpine-$stamp.zip") -Value 'old package'
    }
    $directory
}

function New-TestZip([string] $Directory) {
    $temporaryZip = Join-Path $Directory '.staging.zip'
    $archive = [IO.Compression.ZipFile]::Open($temporaryZip, 'Create')
    try {
        [void]$archive.CreateEntry('VERSION.txt')
    } finally {
        $archive.Dispose()
    }
    $temporaryZip
}

function Assert-ZipNames([string] $Directory, [string[]] $Expected) {
    $actual = @(Get-ChildItem -LiteralPath $Directory -File -Force | ForEach-Object Name)
    if (Compare-Object $Expected $actual -CaseSensitive) {
        throw "Expected [$($Expected -join ', ')]. Found [$($actual -join ', ')]."
    }
}

$root = Join-Path ([IO.Path]::GetTempPath()) "cyberspine-cleanup-test-$([Guid]::NewGuid().ToString('N'))"
[void][IO.Directory]::CreateDirectory($root)
try {
    $directory = New-TestPackageDirectory 'clock-rollback' @('20261217-1001', '20261217-1002', '20261217-1003')
    $path = Join-Path $directory 'CyberSpine-20261217-0959.zip'
    $temporaryZip = New-TestZip $directory
    $hash = (Get-FileHash -LiteralPath $temporaryZip).Hash
    if ((Publish-PackageZip $temporaryZip $path) -cne $path -or (Get-FileHash -LiteralPath $path).Hash -cne $hash) {
        throw 'The ZIP created after clock rollback was not preserved.'
    }
    Assert-ZipNames $directory @('CyberSpine-20261217-0959.zip', 'CyberSpine-20261217-1002.zip', 'CyberSpine-20261217-1003.zip')
    'PASS clock rollback'

    $directory = New-TestPackageDirectory 'normal' @('20261217-1001', '20261217-1002', '20261217-1003')
    $path = Join-Path $directory 'CyberSpine-20261217-1004.zip'
    Set-Content -LiteralPath (Join-Path $directory 'manual-backup.zip') -Value 'keep'
    $expected = @('CyberSpine-20261217-1002.zip', 'CyberSpine-20261217-1003.zip', 'CyberSpine-20261217-1004.zip', 'manual-backup.zip')
    foreach ($run in 1..2) {
        $temporaryZip = New-TestZip $directory
        if ((Publish-PackageZip $temporaryZip $path) -cne $path) { throw "Publish $run did not print the ZIP path." }
        Assert-ZipNames $directory $expected
    }
    'PASS normal retention and same-minute replacement'

    $directory = New-TestPackageDirectory 'locked' @('20261217-1000', '20261217-1001', '20261217-1002', '20261217-1003')
    $lockedPath = Join-Path $directory 'CyberSpine-20261217-1001.zip'
    $path = Join-Path $directory 'CyberSpine-20261217-1004.zip'
    $temporaryZip = New-TestZip $directory
    $hash = (Get-FileHash -LiteralPath $temporaryZip).Hash
    $failure = $null
    $successOutput = [System.Collections.Generic.List[string]]::new()
    try {
        if ($IsWindows) {
            $lock = [IO.File]::Open($lockedPath, 'Open', 'Read', 'None')
            try {
                Publish-PackageZip $temporaryZip $path | ForEach-Object { $successOutput.Add($_) }
            } finally {
                $lock.Dispose()
            }
        } else {
            # Unix allows unlinking open files, so inject the Windows sharing violation.
            & {
                function Remove-Item {
                    [CmdletBinding()]
                    param([string] $LiteralPath, [switch] $Force)
                    if ($LiteralPath -ceq $lockedPath) {
                        throw [IO.IOException]::new('Simulated sharing violation', 0x80070020)
                    }
                    Microsoft.PowerShell.Management\Remove-Item @PSBoundParameters
                }
                Publish-PackageZip $temporaryZip $path | ForEach-Object { $successOutput.Add($_) }
            }
        }
    } catch {
        $failure = $_.Exception.Message
    }
    if (-not $failure -or -not $failure.Contains($path) -or -not $failure.Contains($lockedPath) -or
        -not $failure.Contains('没删掉') -or -not $failure.Contains('占用') -or $successOutput.Count -ne 0) {
        throw "Expected a cleanup error with the saved ZIP, locked ZIP and reason. Got: $failure"
    }
    if ((Get-FileHash -LiteralPath $path).Hash -cne $hash) { throw 'The new ZIP was changed during cleanup.' }
    Assert-ZipNames $directory @('CyberSpine-20261217-1001.zip', 'CyberSpine-20261217-1002.zip', 'CyberSpine-20261217-1003.zip', 'CyberSpine-20261217-1004.zip')
    if ($IsWindows) { 'PASS locked old ZIP (Windows exclusive file handle)' }
    else { 'PASS locked old ZIP (injected Windows sharing violation)' }
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
