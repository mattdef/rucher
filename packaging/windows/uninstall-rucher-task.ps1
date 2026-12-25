<#
.SYNOPSIS
Arrête et supprime la tâche planifiée Windows créée par install-rucher-task.ps1.
#>
[CmdletBinding()]
param(
    [string]$TaskName = "Rucher"
)

$ErrorActionPreference = "Stop"
$task = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
if ($null -eq $task) {
    Write-Host "Tâche '$TaskName' introuvable (déjà supprimée)."
    exit 0
}
Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
Write-Host "Tâche '$TaskName' supprimée."
