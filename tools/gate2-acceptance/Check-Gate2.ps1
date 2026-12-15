[CmdletBinding()]
param(
    [string]$LogDir,
    [ValidateRange(0, ([long]::MaxValue))]
    [long]$BaselineCount
)

$hasBaseline = $PSBoundParameters.ContainsKey('BaselineCount')
$log = $null
$logStatus = 'UNKNOWN'
$logReason = 'local_appdata_unavailable'
try {
    if (-not $PSBoundParameters.ContainsKey('LogDir') -and $env:LOCALAPPDATA) {
        $LogDir = Join-Path -Path $env:LOCALAPPDATA -ChildPath 'CyberSpine/logs' -ErrorAction Stop
    }
    if ($LogDir) {
        $logPath = Join-Path -Path $LogDir -ChildPath 'resident.log' -ErrorAction Stop
        $item = Get-Item -LiteralPath $logPath -Force -ErrorAction Stop
        if ($item -is [IO.FileInfo]) {
            $log = $item
        } else {
            $logStatus = 'FAIL'
            $logReason = 'resident_log_not_a_file'
        }
    } elseif ($PSBoundParameters.ContainsKey('LogDir')) {
        $logReason = 'log_dir_empty'
    }
} catch {
    if ($_.CategoryInfo.Category -eq 'ObjectNotFound') {
        $logStatus = 'FAIL'
        $logReason = 'resident_log_missing'
    } else {
        $logReason = 'resident_log_metadata_unavailable'
    }
}

$readable = $false
if ($null -ne $log) {
    $count = 0L
    $unrecorded = 0L
    $failureCount = 0L
    $lineNumber = 0L
    # Only product-defined reason tags may leave the log reader.
    $reasonPattern = 'directory_missing|identity_changed|directory_unavailable|authorization_failed|approval_expired|open_failed|platform_unavailable'
    # Newer residents append a decimal proposal ID. Keep reading older log entries.
    $entryEnd = '(?:\s+proposal=[1-9][0-9]{0,38})?\s*$'
    $successPattern = '^(?:action=)?action_executed\s+kind=open_workspace\s+receipt=recorded' + $entryEnd
    $failurePattern = '^(?:action=)?action_failed\s+kind=open_workspace\s+reason=(' + $reasonPattern + ')\s+receipt=(recorded|unavailable)' + $entryEnd
    try {
        $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
        $stream = [IO.File]::Open($log.FullName, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share)
        try {
            $reader = $null
            $reader = [IO.StreamReader]::new($stream)
            while ($null -ne ($line = $reader.ReadLine())) {
                $lineNumber++
                if ($line -cmatch '^(?:action=)?action_executed\s+kind=open_workspace(?:\s|$)') {
                    if ($line -cmatch $successPattern) {
                        $count++
                    } else {
                        $unrecorded++
                    }
                } elseif ($line -cmatch '^(?:action=)?action_failed(?:\s|$)') {
                    $failureCount++
                    $lastFailureLine = $lineNumber
                    $lastFailureReason = 'unrecognized_failure_reason'
                    $lastFailureReceipt = 'unknown'
                    if ($line -cmatch $failurePattern) {
                        $lastFailureReason = $Matches[1]
                        $lastFailureReceipt = $Matches[2]
                    }
                }
            }
            $readable = $true
        } finally {
            if ($null -ne $reader) { $reader.Dispose() }
            $stream.Dispose()
        }
    } catch {
        $readable = $false
    }
    if ($readable) {
        'PASS resident_log reason=resident_log_readable'
    } else {
        'UNKNOWN resident_log reason=resident_log_read_unavailable'
    }
    $modified = $log.LastWriteTimeUtc.ToString('o', [Globalization.CultureInfo]::InvariantCulture)
    "PASS log_last_modified reason=timestamp_available utc=$modified"
} else {
    "$logStatus resident_log reason=$logReason"
    'UNKNOWN log_last_modified reason=resident_log_metadata_unavailable'
}

if ($readable) {
    if ($count -gt 0) {
        "PASS receipt_count reason=recorded_open_workspace_receipts count=$count"
    } else {
        'FAIL receipt_count reason=no_recorded_open_workspace_receipts count=0'
    }
    if ($unrecorded -eq 0) {
        'PASS execution_writeback reason=no_execution_without_recorded_receipt count=0'
    } else {
        "FAIL execution_writeback reason=execution_without_recorded_receipt count=$unrecorded"
    }
    if ($failureCount -eq 0) {
        'PASS action_failed reason=no_failure_events count=0'
    } else {
        "FAIL action_failed reason=$lastFailureReason count=$failureCount last_line=$lastFailureLine receipt=$lastFailureReceipt"
    }
    if ($hasBaseline) {
        $delta = $count - $BaselineCount
        if ($delta -eq 1) {
            "PASS baseline_delta reason=exactly_one_recorded_execution baseline=$BaselineCount delta=$delta"
        } else {
            "FAIL baseline_delta reason=expected_one_recorded_execution baseline=$BaselineCount delta=$delta"
        }
    }
} else {
    'UNKNOWN receipt_count reason=resident_log_unreadable'
    'UNKNOWN execution_writeback reason=resident_log_unreadable'
    'UNKNOWN action_failed reason=resident_log_unreadable'
    if ($hasBaseline) {
        'UNKNOWN baseline_delta reason=resident_log_unreadable'
    }
}

foreach ($name in 'cyberspine-tray', 'cyberspine') {
    try {
        $processes = [Diagnostics.Process]::GetProcessesByName($name)
        if ($processes.Length -gt 0) {
            "PASS process_$name reason=process_running count=$($processes.Length)"
        } else {
            "FAIL process_$name reason=process_not_running count=0"
        }
        foreach ($process in $processes) { $process.Dispose() }
    } catch {
        "UNKNOWN process_$name reason=process_query_unavailable"
    }
}
