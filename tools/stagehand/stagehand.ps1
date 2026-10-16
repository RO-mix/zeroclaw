# stagehand.ps1 — внешний исполнитель деплоя zeroclaw (без мозгов, вне контура).
#
# Контракт:
#   Запрос:  C:\Users\Homework\.zeroclaw\deploy-request.json
#     {"exe": "<путь к новому бинарю>", "sha256": "<хэш>",
#      "requester": "<кто>", "reason": "<зачем>", "at": "<ISO>"}
#   Результат: C:\Users\Homework\.zeroclaw\deploy-result.json
#     {"status": "deployed|rolled_back|failed", "detail": "...", "at": "<ISO>"}
#   Запрос после обработки удаляется. Лог: рядом с этим скриптом, stagehand.log.
#
# Инварианты: сервис не остаётся остановленным; при невозможности старта
# нового бинаря выполняется откат на предыдущий (.bak).

$ErrorActionPreference = 'Stop'
$deployDir   = 'C:\Users\Homework\.zeroclaw'
$requestPath = Join-Path $deployDir 'deploy-request.json'
$resultPath  = Join-Path $deployDir 'deploy-result.json'
$serviceName = 'zeroclaw'
$targetExe   = Join-Path $deployDir 'zeroclaw.exe'
$backupExe   = Join-Path $deployDir 'zeroclaw.exe.bak'
$logPath     = Join-Path $PSScriptRoot 'stagehand.log'

function Log($msg) {
    $line = "{0} {1}" -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $msg
    Add-Content -Path $logPath -Value $line
}

function Write-Result($status, $detail) {
    $result = @{ status = $status; detail = $detail; at = (Get-Date).ToString('o') } | ConvertTo-Json -Compress
    [System.IO.File]::WriteAllText($resultPath, $result)
    Log ("RESULT {0}: {1}" -f $status, $detail)
}

if (-not (Test-Path $requestPath)) { exit 0 }

try {
    $req = Get-Content $requestPath -Raw | ConvertFrom-Json
    Log ("REQUEST from {0}: {1}" -f $req.requester, $req.reason)

    # 1. Проверка источника
    if (-not (Test-Path $req.exe)) { throw "source exe not found: $($req.exe)" }
    $actualHash = (Get-FileHash $req.exe -Algorithm SHA256).Hash.ToLower()
    if ($actualHash -ne $req.sha256.ToLower()) {
        throw "sha256 mismatch: got $actualHash, expected $($req.sha256)"
    }

    # 2. Стоп сервиса
    Stop-Service -Name $serviceName -Force
    $deadline = (Get-Date).AddSeconds(30)
    while ((Get-Service -Name $serviceName).Status -ne 'Stopped') {
        if ((Get-Date) -gt $deadline) { throw "service did not stop in 30s" }
        Start-Sleep -Seconds 1
    }

    # 3. Бэкап текущего бинаря
    if (Test-Path $targetExe) { Copy-Item $targetExe $backupExe -Force }

    # 4. Копия нового
    Copy-Item $req.exe $targetExe -Force

    # 5. Старт с верификацией и авто-откатом
    $deployed = $false
    foreach ($attempt in 1..2) {
        try {
            Start-Service -Name $serviceName
            Start-Sleep -Seconds 12
            if ((Get-Service -Name $serviceName).Status -eq 'Running') {
                $deployed = $true
                break
            }
            Log ("start attempt {0}: not running after 12s" -f $attempt)
        } catch {
            Log ("start attempt {0}: {1}" -f $attempt, $_.Exception.Message)
        }
        if ($attempt -eq 1 -and (Test-Path $backupExe)) {
            Log "rolling back to previous exe"
            Stop-Service -Name $serviceName -Force -ErrorAction SilentlyContinue
            Start-Sleep -Seconds 2
            Copy-Item $backupExe $targetExe -Force
        }
    }

    if ($deployed) {
        Write-Result 'deployed' ("ok, hash {0}" -f $actualHash.Substring(0, 12))
    } else {
        Write-Result 'rolled_back' 'new binary did not stay running; previous exe restored'
    }
} catch {
    # Любая ошибка: попытка вернуть сервис к жизни на старом бинаре
    Log ("ERROR: {0}" -f $_.Exception.Message)
    try {
        if ((Get-Service -Name $serviceName).Status -ne 'Running') {
            if (Test-Path $backupExe) { Copy-Item $backupExe $targetExe -Force }
            Start-Service -Name $serviceName -ErrorAction SilentlyContinue
        }
        Write-Result 'failed' $_.Exception.Message
    } catch {
        Write-Result 'failed' ("unrecoverable: {0}; {1}" -f $_.Exception.Message, $req.reason)
    }
} finally {
    if (Test-Path $requestPath) { Remove-Item $requestPath -Force }
}
