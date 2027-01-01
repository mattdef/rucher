<#
.SYNOPSIS
Mesure l'empreinte mémoire d'un processus Windows (WorkingSet64 /
PrivateMemorySize64), pour la procédure RSS de docs/PERF_BASELINE.md.

.EXAMPLE
.\scripts\measure-rss.ps1 -Id 12345
.\scripts\measure-rss.ps1 -Name rucher -Samples 5 -IntervalMs 1000

Par défaut, cherche les processus nommés « rucher ». Ajouter -All pour
inclure tous les processus correspondants au lieu du premier seulement.
#>
[CmdletBinding()]
param(
    [int]$Id,
    [string]$Name = 'rucher',
    [int]$Samples = 1,
    [int]$IntervalMs = 1000,
    [switch]$All
)

$ErrorActionPreference = 'Stop'

function Get-TargetProcesses {
    param(
        [int]$ProcessId,
        [bool]$HasId,
        [string]$ProcName,
        [bool]$Every
    )
    if ($HasId) {
        $proc = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
        if (-not $proc) {
            throw "Aucun processus avec l'id $ProcessId."
        }
        return @($proc)
    }
    $procs = @(Get-Process -Name $ProcName -ErrorAction SilentlyContinue)
    if ($procs.Count -eq 0) {
        throw "Aucun processus nommé « $ProcName » en cours d'exécution."
    }
    if ($Every) { return $procs }
    return @($procs[0])
}

# $PSBoundParameters est propre à la portée du script : le tester ici,
# avant l'appel à la fonction (qui recevrait ses propres paramètres).
$hasId = $PSBoundParameters.ContainsKey('Id')
$targets = Get-TargetProcesses -ProcessId $Id -HasId $hasId -ProcName $Name -Every $All.IsPresent

for ($sample = 1; $sample -le $Samples; $sample++) {
    foreach ($target in $targets) {
        # Relire le processus à chaque échantillon (les compteurs bougent).
        $proc = Get-Process -Id $target.Id -ErrorAction SilentlyContinue
        if (-not $proc) { continue }
        $proc.Refresh()
        [pscustomobject]@{
            HeureUtc      = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
            Id            = $proc.Id
            Processus     = $proc.ProcessName
            WorkingSetMiB = [math]::Round($proc.WorkingSet64 / 1MB, 2)
            PrivateMiB    = [math]::Round($proc.PrivateMemorySize64 / 1MB, 2)
        }
    }
    if ($sample -lt $Samples -and $IntervalMs -gt 0) {
        Start-Sleep -Milliseconds $IntervalMs
    }
}
