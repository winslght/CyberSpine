[CmdletBinding()]
param([switch]$Execute)

. "$PSScriptRoot/Common.ps1"
Invoke-Validation 'Sensing' -Execute:$Execute
