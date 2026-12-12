[CmdletBinding()]
param([switch]$Execute)

. "$PSScriptRoot/Common.ps1"
Invoke-Validation 'Inventory' -Execute:$Execute
