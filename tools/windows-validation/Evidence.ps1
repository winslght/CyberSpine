# Opt-in synthetic Windows evidence runner. PowerShell 5.1+.
param([switch]$Execute)
if (-not $Execute) {
    Write-Output 'Dry run. Add -Execute to run synthetic tests and write a report.'
    exit 0
}
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$reportDir = Join-Path $root 'target/windows-validation'
$oldLocation = Get-Location
$identity = $null
$oldSid = [Environment]::GetEnvironmentVariable('CYBERSPINE_TEST_USER_SID', 'Process')
$lines = New-Object 'System.Collections.Generic.List[string]'
$results = New-Object 'System.Collections.Generic.List[object]'
$failed = $false

function Invoke-SetPart {
    param([string[]]$CargoArgs)
    # Keep native stderr in memory; never write raw output, which may contain paths.
    $previousPreference = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = @(& cargo.exe @CargoArgs 2>&1 | ForEach-Object { "$_" })
        $code = $LASTEXITCODE
    } catch {
        $output = @()
        $code = -1
    } finally { $ErrorActionPreference = $previousPreference }
    $summaries = @($output | Where-Object { $_ -match '^test result: (ok|FAILED)\. \d+ passed; \d+ failed;' })
    $passed = 0
    $failCount = 0
    if ($summaries.Count -gt 0 -and $summaries[-1] -match '^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed;') {
        $passed = [int]$Matches[1]
        $failCount = [int]$Matches[2]
    }
    $failureLines = @($output | ForEach-Object {
        if ($_ -match '^test ([A-Za-z0-9_:]+) \.\.\. FAILED\s*$') { "test $($Matches[1]) ... FAILED" }
        elseif ($_ -match '^thread ''([A-Za-z0-9_:]+)'' panicked at') { "thread $($Matches[1]) panicked (details omitted)" }
        elseif ($_ -match '^\s*(left|right):\s*(Unavailable|Missing)\s*$') { "$($Matches[1]): $($Matches[2])" }
    })
    return @{ passed = $passed; failed = $failCount; exit = $code; summaries = $summaries.Count; failures = $failureLines }
}

function Add-Set {
    param([string]$Name, [object[]]$Parts, [int]$Expected)
    $pass = 0; $fail = 0; $bad = $false
    foreach ($part in $Parts) {
        $pass += $part.passed; $fail += $part.failed
        if ($part.exit -ne 0 -or $part.summaries -eq 0) { $bad = $true }
    }
    if (($pass + $fail) -ne $Expected -or $fail -ne 0) { $bad = $true }
    $status = if ($bad) { 'FAIL' } else { 'PASS' }
    if ($bad) { $script:failed = $true }
    $results.Add([pscustomobject]@{ Set = $Name; Status = $status; Passed = $pass; Failed = $fail })
    $lines.Add("[$Name] status=$status passed=$pass failed=$fail expected=$Expected")
    foreach ($part in $Parts) {
        $lines.Add("  cargo_exit=$($part.exit)")
        foreach ($line in $part.failures) { $lines.Add("  $line") }
    }
    if ($bad -and $fail -eq 0) { $lines.Add('  Run incomplete or unexpected test count; inspect prerequisites locally.') }
}

try {
    Set-Location -LiteralPath $root
    $commit = (& git.exe rev-parse HEAD 2>$null | Select-Object -First 1)
    if ($LASTEXITCODE -ne 0 -or $commit -notmatch '^[0-9a-f]{40}$') { throw 'Cannot read commit.' }
    $null = & git.exe status --porcelain --untracked-files=normal 2>$null
    if ($LASTEXITCODE -ne 0) { throw 'Cannot read tree status.' }
    $tree = if (@(& git.exe status --porcelain --untracked-files=normal 2>$null).Count -eq 0) { 'clean' } else { 'dirty' }
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    # UserInteractive indicates an interactive window station, not an unlocked desktop.
    $interactive = [Environment]::UserInteractive
    $rust = & rustc.exe --version 2>$null
    if ($LASTEXITCODE -ne 0 -or $rust -notmatch '^rustc [0-9]') { throw 'Cannot read rustc version.' }
    $cargo = & cargo.exe --version 2>$null
    if ($LASTEXITCODE -ne 0 -or $cargo -notmatch '^cargo [0-9]') { throw 'Cannot read cargo version.' }
    $lines.Add('CyberSpine synthetic Windows evidence v1')
    $lines.Add("timestamp_utc=$([DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ'))")
    $lines.Add("repo=$root")
    $lines.Add("commit=$commit tree=$tree session_id=$session interactive_window_station=$interactive")
    $lines.Add("rustc=$rust")
    $lines.Add("cargo=$cargo")
    if ($session -eq 0) {
        $warning = 'WARNING: Session 0: Credential Manager and named-pipe identity failures may reflect session-0 limits; they are not a product verdict.'
        Write-Warning $warning
        $lines.Add($warning)
    }
    $common = @('--offline','--locked','-j','2')
    $testFlags = @('--','--ignored','--test-threads=1')
    $job = Invoke-SetPart (@('test','-p','cyberspine-acp','--lib') + $common + @('process::windows::tests::') + $testFlags)
    Add-Set 'ACP Job Object' @($job) 6
    try {
        $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
        [Environment]::SetEnvironmentVariable('CYBERSPINE_TEST_USER_SID', $identity.User.Value, 'Process')
        $pipeLib = Invoke-SetPart (@('test','-p','cyberspine-ipc','--lib') + $common + $testFlags)
        $pipeIntegration = Invoke-SetPart (@('test','-p','cyberspine-ipc','--test','windows') + $common + $testFlags)
        Add-Set 'IPC named-pipe' @($pipeLib, $pipeIntegration) 3
    } catch {
        $unavailable = @{ passed = 0; failed = 0; exit = -1; summaries = 0; failures = @('Identity unavailable; pipe set did not complete.') }
        Add-Set 'IPC named-pipe' @($unavailable) 3
    } finally {
        [Environment]::SetEnvironmentVariable('CYBERSPINE_TEST_USER_SID', $oldSid, 'Process')
        if ($identity) { $identity.Dispose(); $identity = $null }
    }
    $credential = Invoke-SetPart (@('test','-p','cyberspine-secrets-win','--test','credential_manager') + $common + $testFlags)
    Add-Set 'Credential Manager synthetic' @($credential) 1
    $lines.Add('[Sensing interactive] status=SKIPPED reason=requires user-present desktop')
    $lines.Add('[GPUI preview] status=SKIPPED reason=requires user-present desktop')
    $results.Add([pscustomobject]@{ Set = 'Sensing interactive'; Status = 'SKIPPED'; Passed = '-'; Failed = '-' })
    $results.Add([pscustomobject]@{ Set = 'GPUI preview'; Status = 'SKIPPED'; Passed = '-'; Failed = '-' })
    New-Item -ItemType Directory -Path $reportDir -Force | Out-Null
    $report = Join-Path $reportDir ("evidence-{0}-{1}.txt" -f [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ'), [guid]::NewGuid().ToString('N'))
    [IO.File]::WriteAllLines($report, $lines.ToArray(), [Text.Encoding]::UTF8)
    $results | Format-Table -AutoSize | Out-String | Write-Output
    Write-Output "Report: $report"
} catch {
    Write-Error 'Evidence runner could not complete; check prerequisites locally.' -ErrorAction Continue
    $failed = $true
} finally {
    [Environment]::SetEnvironmentVariable('CYBERSPINE_TEST_USER_SID', $oldSid, 'Process')
    if ($identity) { $identity.Dispose() }
    Set-Location -LiteralPath $oldLocation
}
if ($failed) { exit 1 }
exit 0
