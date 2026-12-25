<#
.SYNOPSIS
Installe une tâche planifiée Windows qui démarre `rucher serve` à l'ouverture de session.

.DESCRIPTION
L'application n'est pas un service Windows natif : une tâche planifiée exécutée avec
les droits de l'utilisateur courant est le moyen le plus simple de la maintenir en
arrière-plan, avec redémarrage automatique en cas d'échec.

.EXAMPLE
.\install-rucher-task.ps1 -BinaryPath "C:\Users\moi\.cargo\bin\rucher.exe" -LogFile "C:\Users\moi\.rucher\logs\rucher.log"
#>
[CmdletBinding()]
param(
    [string]$BinaryPath = (Join-Path $env:USERPROFILE ".cargo\bin\rucher.exe"),
    [string]$DataDir = (Join-Path $env:USERPROFILE ".rucher"),
    [string]$LogFile = (Join-Path $env:USERPROFILE ".rucher\logs\rucher.log"),
    [int]$Port = 7878,
    [string]$TaskName = "Rucher"
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $BinaryPath)) {
    throw "Binaire introuvable : $BinaryPath (renseigner -BinaryPath ou installer via cargo install --path apps/rucher)."
}

$logDir = Split-Path -Parent $LogFile
if ($logDir -and -not (Test-Path -LiteralPath $logDir)) {
    New-Item -ItemType Directory -Path $logDir -Force | Out-Null
}

$arguments = "serve --host 127.0.0.1 --port $Port --data-dir `"$DataDir`" --log-file `"$LogFile`""
$action = New-ScheduledTaskAction `
    -Execute $BinaryPath `
    -Argument $arguments `
    -WorkingDirectory (Split-Path -Parent $BinaryPath)
$trigger = New-ScheduledTaskTrigger -AtLogOn -User "$env:USERDOMAIN\$env:USERNAME"
$principal = New-ScheduledTaskPrincipal `
    -UserId "$env:USERDOMAIN\$env:USERNAME" `
    -LogonType Interactive `
    -RunLevel Limited
$settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1)

Register-ScheduledTask `
    -TaskName $TaskName `
    -Action $action `
    -Trigger $trigger `
    -Principal $principal `
    -Settings $settings `
    -Description "Serveur local Rucher (agents de code) sur 127.0.0.1:$Port" `
    -Force | Out-Null

Start-ScheduledTask -TaskName $TaskName
Write-Host "Tâche '$TaskName' enregistrée et démarrée."
Write-Host "Logs : $LogFile (rotation quotidienne, 14 fichiers conservés)."
Write-Host "Vérifier : Invoke-RestMethod http://127.0.0.1:$Port/health"
