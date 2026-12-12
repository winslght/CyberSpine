[CmdletBinding()]
param([switch]$Execute)

. "$PSScriptRoot/Common.ps1"
Invoke-Validation 'Pipe' -Execute:$Execute
