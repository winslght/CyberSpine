[CmdletBinding()]
param([switch]$Execute, [switch]$Opaque)

. "$PSScriptRoot/Common.ps1"
Invoke-Validation 'Preview' -Execute:$Execute -Opaque:$Opaque
