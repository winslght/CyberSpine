#requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Repository,
    [Parameter(Mandatory)] [ValidatePattern('^[0-9a-f]{40}$')] [string] $Revision,
    [string] $PreviousPackageCommit,
    [Parameter(Mandatory)] [string] $OutputPath
)

$ErrorActionPreference = 'Stop'
$sourcePath = Join-Path $Repository 'tools/windows-package-notes.json'

if (-not $PreviousPackageCommit) {
    $changes = '未找到上一包的构建提交，无法比较。'
} else {
    if ($PreviousPackageCommit -cnotmatch '^[0-9a-f]{40}$') { throw 'Invalid previous package commit.' }
    git -C $Repository merge-base --is-ancestor $PreviousPackageCommit $Revision 2>$null
    if ($LASTEXITCODE -ne 0) {
        $changes = '上一包的提交无法在当前 Git 历史中确认为祖先，无法比较。'
    } else {
        $outputEncoding = [Console]::OutputEncoding
        try {
            [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
            $subjects = @(git -C $Repository -c i18n.logOutputEncoding=UTF-8 log --no-notes --no-show-signature `
                --no-color --reverse --format='%h %s' "$PreviousPackageCommit..$Revision")
            if ($LASTEXITCODE -ne 0) { throw 'Cannot read the package commit range.' }
        } finally {
            [Console]::OutputEncoding = $outputEncoding
        }
        $changes = if ($subjects.Count) { $subjects -join '；' } else { '与上一包使用同一提交，无新增提交。' }
    }
}

$source = $null
$missing = if (-not (Test-Path -LiteralPath $sourcePath -PathType Leaf)) {
    '仓库说明源文件缺失。'
} else {
    try {
        $content = Get-Content -LiteralPath $sourcePath -Raw -Encoding utf8
        if ([string]::IsNullOrWhiteSpace($content)) {
            '仓库说明源文件为空。'
        } else {
            $source = ConvertFrom-Json -InputObject $content -AsHashtable
            if ($source -isnot [System.Collections.IDictionary]) { '仓库说明源文件应为 JSON 对象。' }
        }
    } catch {
        '仓库说明源文件无法读取或解析。'
    }
}
if ($missing) { Write-Warning "${missing} ($sourcePath)" }

$summary = if (-not $missing) { $source['改动'] }
if ($summary -is [string] -and -not [string]::IsNullOrWhiteSpace($summary)) {
    $summary = $summary.Trim() -replace '\s+', ' '
    $changes = "$summary 上一包比较：$changes"
}

$lines = @("改动：$changes")
foreach ($label in '建议验证', '尚未验证', '已知问题') {
    $value = $missing
    if (-not $value) {
        $value = $source[$label]
        if ($value -isnot [string] -or [string]::IsNullOrWhiteSpace($value)) {
            $value = '仓库说明源中此项缺失、为空或不是文本。'
            Write-Warning "${label}：${value} ($sourcePath)"
        } else {
            $value = $value.Trim() -replace '\s+', ' '
        }
    }
    $lines += "${label}：$value"
}

Set-Content -LiteralPath $OutputPath -Value $lines -Encoding utf8BOM
