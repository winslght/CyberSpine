# PowerShell 7.4+. Only fixed fields and validated numbers leave this module.
function Invoke-Probe {
    param([string]$Name, [string]$Program, [string[]]$Arguments,
          [int]$Seconds = 900, [switch]$Window)
    $result = [ordered]@{ exit = $null; timeout = $false }
    $report.steps[$Name] = $result
    $process = [Diagnostics.Process]::new()
    try {
        $info = $process.StartInfo
        if ([IO.Path]::IsPathFullyQualified($Program)) {
            $info.FileName = [IO.Path]::GetFullPath($Program)
        } else {
            $info.FileName = (Get-Command $Program -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
        }
        $info.WorkingDirectory = $root
        $info.UseShellExecute = $false
        $info.RedirectStandardOutput = $true
        $info.RedirectStandardError = $true
        $info.RedirectStandardInput = $true
        foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
        $info.Environment['CARGO_NET_OFFLINE'] = 'true'
        $info.Environment['RUSTUP_AUTO_INSTALL'] = '0'
        $info.Environment['RUSTUP_NO_UPDATE_CHECK'] = '1'
        if ($scratch) {
            $info.Environment['CARGO_TARGET_DIR'] = $build
            $info.Environment['TEMP'] = $scratch
            $info.Environment['TMP'] = $scratch
        }
        if ($Name -eq 'pipe') {
            $info.Environment['CYBERSPINE_TEST_USER_SID'] = $identity.User.Value
        }
        if (!$process.Start()) { throw 'start' }
        $process.StandardInput.Close()
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.BaseStream.CopyToAsync([IO.Stream]::Null)
        $timer = [Diagnostics.Stopwatch]::StartNew()
        if ($Window) {
            $result.windowSeen = $false
            while (!$process.WaitForExit(200) -and $timer.Elapsed.TotalSeconds -lt $Seconds) {
                $process.Refresh()
                if ($process.MainWindowHandle -ne 0) { $result.windowSeen = $true }
            }
        }
        $remaining = [Math]::Max(0, [int](1000 * $Seconds - $timer.ElapsedMilliseconds))
        if (!$process.WaitForExit($remaining)) {
            $result.timeout = $true
            throw 'timeout'
        }
        $result.exit = $process.ExitCode
        if (!$stdout.Wait(5000) -or !$stderr.Wait(5000)) { throw 'drain' }
        if ($result.exit -ne 0 -or ($Window -and !$result.windowSeen)) { throw 'probe' }
        return $stdout.Result
    } finally {
        try {
            if (!$process.HasExited) {
                $process.Kill($true)
                if (!$process.WaitForExit(5000)) { throw 'cleanup' }
            }
        } finally { $process.Dispose() }
    }
}

function Get-Inventory {
    foreach ($tool in 'cl','link','rc','cmake','rustc','cargo','rustup') {
        $report.tools[$tool] = [bool](Get-Command "$tool.exe" -CommandType Application -ErrorAction SilentlyContinue)
    }
    $cargoHome = $env:CARGO_HOME
    if (!$cargoHome) { $cargoHome = "$HOME/.cargo" }
    foreach ($package in 'gpui-kit-0.13.0','windows-0.62.2') {
        $report.tools[$package] = [bool](Get-ChildItem -LiteralPath "$cargoHome/registry/cache" -Recurse -Filter "$package.crate" -File -ErrorAction SilentlyContinue)
    }
    $report.hostLock = Test-Path -LiteralPath "$hostDir/Cargo.lock"
    if (!$Execute) { return }
    foreach ($tool in 'rustc','cargo','cmake') {
        if ($report.tools[$tool]) {
            $line = Invoke-Probe $tool "$tool.exe" @('--version') 15
            if ($line -notmatch "\A$tool (?:version )?([0-9]+\.[0-9]+\.[0-9]+)") { throw 'version' }
            $report.steps[$tool].version = $Matches[1]
        }
    }
    $rust = Invoke-Probe compiler rustc.exe @('-Vv') 15
    $report.msvcHost = $rust -match '(?m)^host: x86_64-pc-windows-msvc\r?$'
    $report.rustFloor = [version]$report.steps.rustc.version -ge [version]'1.100.0'
    $sysroot = (Invoke-Probe std rustc.exe @('--target',$target,'--print','target-libdir') 15).Trim()
    $report.msvcStd = [bool](Get-ChildItem -LiteralPath $sysroot -Filter 'libstd-*.rlib' -ErrorAction SilentlyContinue)
    if (!$report.msvcHost -or !$report.rustFloor -or !$report.msvcStd -or $report.tools.Values -contains $false) { $report.status = 'incomplete' }
}

function Invoke-Validation {
    param($Case, [switch]$Execute, [switch]$Opaque)
    $ErrorActionPreference = 'Stop'
    $target = 'x86_64-pc-windows-msvc'
    $root = [IO.Path]::GetFullPath("$PSScriptRoot/../..")
    $hostDir = "$root/crates/cyberspine-ui/host"
    $identity = $null
    $scratch = $null
    $report = [ordered]@{
        case = $Case; target = $target; execute = [bool]$Execute; opaque = [bool]$Opaque
        status = 'planned'; steps = [ordered]@{}; tools = [ordered]@{}
    }
    try {
        if (!$IsWindows -or $PSVersionTable.PSVersion -lt [version]'7.4') { $report.status = 'unsupported'; return }
        $report.osBuild = [Environment]::OSVersion.Version.Build
        if ($Execute) {
            $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
            $principal = [Security.Principal.WindowsPrincipal]::new($identity)
            if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
                $report.status = 'elevated'
                return
            }
        }
        if ($Case -eq 'Inventory') { Get-Inventory }
        if (!$Execute) { return }
        if ($Case -ne 'Inventory') {
            $scratch = (New-Item -ItemType Directory -Path "$root/.validation-$([guid]::NewGuid().ToString('N'))").FullName
            $build = "$scratch/target"
            $flags = @('--offline','--locked','--target',$target)
            switch ($Case) {
                Workspace {
                    $null = Invoke-Probe build cargo.exe (@('build','--workspace') + $flags)
                    $null = Invoke-Probe jobPeer cargo.exe (@('test','-p','cyberspine-acp','--test','stdio') + $flags)
                    $output = Invoke-Probe tests cargo.exe (@('test','--workspace') + $flags)
                    $report.passed = 0
                    $report.ignored = 0
                    foreach ($summary in [regex]::Matches($output,'(?m)^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored;')) {
                        $report.passed += [int]$summary.Groups[1].Value
                        $report.ignored += [int]$summary.Groups[2].Value
                    }
                    if (!$report.passed) { throw 'empty' }
                }
                Pipe {
                    $test = 'windows::tests::first_instance_and_both_roles'
                    $options = @('test','-p','cyberspine-ipc','--lib') + $flags
                    $null = Invoke-Probe compile cargo.exe ($options + '--no-run')
                    $output = Invoke-Probe pipe cargo.exe ($options + @($test,'--','--ignored','--exact')) 60
                    if ($output -notmatch '(?m)^test result: ok\. 1 passed; 0 failed;') { throw 'empty' }
                    $report.passed = 1
                }
                Sensing {
                    $metadata = Invoke-Probe metadata cargo.exe @('metadata','--no-deps','--format-version','1','--locked')
                    $package = ($metadata | ConvertFrom-Json).packages | Where-Object name -CEQ 'cyberspine-app'
                    if (!$package.version) { throw 'missing workspace package version' }
                    $toml = [IO.File]::ReadAllText("$PSScriptRoot/sensing.toml").Replace('@CyberSpineVersion@', $package.version)
                    [IO.File]::WriteAllText("$scratch/Cargo.toml", $toml)
                    Copy-Item -LiteralPath "$PSScriptRoot/sensing.rs" -Destination $scratch
                    $manifest = @('--manifest-path',"$scratch/Cargo.toml")
                    $null = Invoke-Probe compile cargo.exe (@('build','--offline','--target',$target) + $manifest)
                    $output = Invoke-Probe sample "$build/$target/debug/sensing-check.exe" @() 50
                    if ($output -notmatch '\A(\d+) (\d+) (\d+) (\d+) (\d+) (\d+)\s*\z') { throw 'format' }
                    $i = 1
                    foreach ($key in 'unlocked','locked','lockTemporary','foreground','foregroundTemporary','unavailable') {
                        $report[$key] = [int]$Matches[$i]
                        $i++
                    }
                    if (!$report.foreground -or !$report.unlocked) { $report.status = 'incomplete' }
                }
                Preview {
                    $toml = [IO.File]::ReadAllText("$hostDir/Cargo.toml").Replace('path = ".."', 'path = "../crates/cyberspine-ui"')
                    [IO.File]::WriteAllText("$scratch/Cargo.toml", $toml)
                    Copy-Item -LiteralPath "$hostDir/src" -Destination $scratch -Recurse
                    $manifest = @('--manifest-path',"$scratch/Cargo.toml")
                    if (Test-Path -LiteralPath "$hostDir/Cargo.lock") {
                        Copy-Item -LiteralPath "$hostDir/Cargo.lock" -Destination $scratch
                        $report.lock = 'provided'
                    } else {
                        $null = Invoke-Probe resolve cargo.exe (@('generate-lockfile','--offline') + $manifest)
                        $report.lock = 'temporary'
                    }
                    $report.lockHash = (Get-FileHash -LiteralPath "$scratch/Cargo.lock").Hash
                    $null = Invoke-Probe compile cargo.exe (@('build','--release') + $flags + $manifest) 3600
                    $options = @()
                    if ($Opaque) { $options += '--opaque' }
                    $null = Invoke-Probe preview "$build/$target/release/cyberspine-ui-preview.exe" $options 1800 -Window
                }
            }
        }
        if ($report.status -eq 'planned') { $report.status = 'passed' }
    } catch {
        $report.status = 'failed'
    } finally {
        if ($scratch) {
            try { Remove-Item -LiteralPath $scratch -Recurse -Force }
            catch { $report.status = 'cleanup_failed' }
        }
        if ($identity) { $identity.Dispose() }
        $report | ConvertTo-Json -Depth 5 -Compress
    }
}
