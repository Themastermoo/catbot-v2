# Installs Catbot V2 cleanly into %LOCALAPPDATA%\Programs\Catbot V2\ (no admin required).
# - Stops any running CatbotV2.exe before upgrading
# - Saves the previous version into previous\ for rollback
# - Registers Catbot V2 in Windows Installed Apps (Add or Remove Programs)
# - Creates Start Menu & Desktop shortcuts with the Catbot V2 icon
# - Launches Catbot V2 cleanly with no console window
$ErrorActionPreference = "Stop"

$Src = Join-Path $PSScriptRoot "app"
$VerJson = Get-Content (Join-Path $Src "version.json") -Raw | ConvertFrom-Json
$Version = $VerJson.version

$InstallDir = Join-Path $env:LOCALAPPDATA "Programs\Catbot V2"
$DataRoot   = Join-Path $env:LOCALAPPDATA "CatbotV2"
$PrevDir    = Join-Path $InstallDir "previous"

Write-Host "Installing Catbot V2 $Version to $InstallDir ..." -ForegroundColor Cyan

# 1. Stop any running CatbotV2 instance cleanly so binaries can be updated without locks.
$running = Get-Process -Name "CatbotV2" -ErrorAction SilentlyContinue
if ($running) {
    Write-Host "Closing running Catbot V2..." -ForegroundColor Yellow
    $running | ForEach-Object { $_.CloseMainWindow() | Out-Null }
    Start-Sleep -Milliseconds 900
    Get-Process -Name "CatbotV2" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
}

# 2. Preserve existing installed version for rollback if present.
New-Item -ItemType Directory -Force -Path $InstallDir, $DataRoot | Out-Null
$ExistingExe = Join-Path $InstallDir "CatbotV2.exe"
if (Test-Path $ExistingExe) {
    if (Test-Path $PrevDir) { Remove-Item -Recurse -Force $PrevDir -ErrorAction SilentlyContinue }
    New-Item -ItemType Directory -Force -Path $PrevDir | Out-Null
    foreach ($f in @("CatbotV2.exe", "catbot-cli.exe", "WebView2Loader.dll", "version.json", "catbot-v2.ico")) {
        $p = Join-Path $InstallDir $f
        if (Test-Path $p) { Copy-Item -Path $p -Destination $PrevDir -Force -ErrorAction SilentlyContinue }
    }
}

# 3. Copy app files + uninstaller into %LOCALAPPDATA%\Programs\Catbot V2\
Copy-Item -Path "$Src\*" -Destination $InstallDir -Recurse -Force
if (Test-Path (Join-Path $PSScriptRoot "Uninstall.ps1")) {
    Copy-Item -Path (Join-Path $PSScriptRoot "Uninstall.ps1") -Destination (Join-Path $InstallDir "Uninstall.ps1") -Force
}

$Exe   = Join-Path $InstallDir "CatbotV2.exe"
$Icon  = Join-Path $InstallDir "catbot-v2.ico"
$UnPs1 = Join-Path $InstallDir "Uninstall.ps1"
$UnCmd = Join-Path $InstallDir "Uninstall.cmd"
@"
@echo off
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0Uninstall.ps1"
"@ | Set-Content -Path $UnCmd -Encoding ASCII

# Record active install metadata in %LOCALAPPDATA%\CatbotV2\current.json
@{
    current      = $Version
    install_dir  = $InstallDir
    exe          = $Exe
    installed_at = (Get-Date).ToString("o")
} | ConvertTo-Json | Set-Content (Join-Path $DataRoot "current.json")

# 4. Register in Windows Installed Apps (Settings -> Apps -> Installed apps)
$UninstKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\CatbotV2"
New-Item -Path $UninstKey -Force | Out-Null
$SizeKB = [int]((Get-ChildItem $InstallDir -File | Measure-Object -Property Length -Sum).Sum / 1KB)
Set-ItemProperty -Path $UninstKey -Name "DisplayName"      -Value "Catbot V2"
Set-ItemProperty -Path $UninstKey -Name "DisplayVersion"   -Value $Version
Set-ItemProperty -Path $UninstKey -Name "Publisher"        -Value "Catbot"
Set-ItemProperty -Path $UninstKey -Name "InstallLocation"  -Value $InstallDir
$DisplayIcon = "$Exe,0"
if (Test-Path $Icon) { $DisplayIcon = "$Icon,0" }
Set-ItemProperty -Path $UninstKey -Name "DisplayIcon"      -Value $DisplayIcon
Set-ItemProperty -Path $UninstKey -Name "UninstallString"  -Value "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$UnPs1`""
Set-ItemProperty -Path $UninstKey -Name "NoModify"         -Value 1 -Type DWord
Set-ItemProperty -Path $UninstKey -Name "NoRepair"         -Value 1 -Type DWord
Set-ItemProperty -Path $UninstKey -Name "EstimatedSize"    -Value $SizeKB -Type DWord

# 5. Create Desktop and Start Menu shortcuts with the Catbot V2 icon
$Wsh = New-Object -ComObject WScript.Shell
$StartMenuDir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Catbot V2"
New-Item -ItemType Directory -Force -Path $StartMenuDir | Out-Null

# Remove legacy flat Start Menu shortcut if present
$LegacyLnk = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Catbot V2.lnk"
if (Test-Path $LegacyLnk) { Remove-Item -Force $LegacyLnk -ErrorAction SilentlyContinue }

foreach ($TargetLnk in @(
    (Join-Path ([Environment]::GetFolderPath("Desktop")) "Catbot V2.lnk"),
    (Join-Path $StartMenuDir "Catbot V2.lnk")
)) {
    $Lnk = $Wsh.CreateShortcut($TargetLnk)
    $Lnk.TargetPath       = $Exe
    $Lnk.WorkingDirectory = $InstallDir
    $Lnk.Description      = "Catbot V2 — Local-First AI Assistant"
    if (Test-Path $Icon) { $Lnk.IconLocation = "$Icon,0" } else { $Lnk.IconLocation = "$Exe,0" }
    $Lnk.Save()
}

$UnLnk = $Wsh.CreateShortcut((Join-Path $StartMenuDir "Uninstall Catbot V2.lnk"))
$UnLnk.TargetPath       = "powershell.exe"
$UnLnk.Arguments        = "-NoProfile -ExecutionPolicy Bypass -File `"$UnPs1`""
$UnLnk.WorkingDirectory = $InstallDir
$UnLnk.Description      = "Uninstall Catbot V2 (keeps your chats and bots)"
if (Test-Path $Icon) { $UnLnk.IconLocation = "$Icon,0" }
$UnLnk.Save()

# 6. Add %LOCALAPPDATA%\Programs\Catbot V2 to User PATH cleanly (for catbot-cli)
$UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ([string]::IsNullOrWhiteSpace($UserPath)) {
    [Environment]::SetEnvironmentVariable("Path", $InstallDir, "User")
} elseif (($UserPath -split ";") -notcontains $InstallDir) {
    [Environment]::SetEnvironmentVariable("Path", "$UserPath;$InstallDir", "User")
}

Write-Host "Installed Catbot V2 $Version to $InstallDir" -ForegroundColor Green
Write-Host "You can safely delete the downloaded ZIP folder." -ForegroundColor Gray
Start-Process -FilePath $Exe -WorkingDirectory $InstallDir
