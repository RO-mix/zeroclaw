# watch_inbox.ps1 — событийный триггер father-bridge.
# Висит на FileSystemWatcher: при появлении *.json в inbox запускает
# wake_father.py (лимиты, idle-guard, herdr agent prompt). Без опроса.
$ErrorActionPreference = 'Continue'
$bridge = 'C:\Users\Homework\.zeroclaw\agents\demiurge\workspace\BRIDGE'
$inbox = Join-Path $bridge 'inbox'
$log = Join-Path $bridge 'wake.log'

Add-Content -Path $log -Value "$(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') watcher started"

$watcher = New-Object System.IO.FileSystemWatcher
$watcher.Path = $inbox
$watcher.Filter = '*.json'
$watcher.IncludeSubdirectories = $false
$watcher.EnableRaisingEvents = $true

$action = {
    Start-Process -FilePath 'C:\Python313\pythonw.exe' `
        -ArgumentList 'D:\PROG\zeroclaw\tools\father-bridge\wake_father.py' `
        -WindowStyle Hidden
}

Register-ObjectEvent -InputObject $watcher -EventName Created -Action $action | Out-Null
Register-ObjectEvent -InputObject $watcher -EventName Renamed -Action $action | Out-Null

# Держим скрипт живым; действия событий выполняются подпиской автоматически.
while ($true) { Start-Sleep -Seconds 3600 }
