[CmdletBinding()]
param([switch]$Execute)

. "$PSScriptRoot/Common.ps1"
Invoke-Validation 'Workspace' -Execute:$Execute
