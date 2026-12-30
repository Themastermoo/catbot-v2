# Uninstalls Catbot V2 from %LOCALAPPDATA%\Programs\Catbot V2\ (leaves user data in %LOCALAPPDATA%\CatbotV2 untouched).
$ErrorActionPreference = "Stop"

$InstallDir   = Join-Path $env:LOCALAPPDATA "Programs\Catbot V2"
$StartMenuDir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Catbot V2"
$DesktopLnk   = Join-Path ([Environment]::GetFolderPath("Desktop")) "Catbot V2.lnk"
$UninstKey    = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\CatbotV2"

Write-Host "Stopping Catbot V2..." -ForegroundColor Yellow
Get-Process -Name "CatbotV2" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 400

if (Test-Path $DesktopLnk)   { Remove-Item -Force $DesktopLnk -ErrorAction SilentlyContinue }
if (Test-Path $StartMenuDir) { Remove-Item -Recurse -Force $StartMenuDir -ErrorAction SilentlyContinue }
if (Test-Path $UninstKey)    { Remove-Item -Recurse -Force $UninstKey -ErrorAction SilentlyContinue }

# Remove install dir from User PATH
$UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($UserPath) {
    $Cleaned = ($UserPath -split ";" | Where-Object { $_ -and $_ -ne $InstallDir }) -join ";"
    [Environment]::SetEnvironmentVariable("Path", $Cleaned, "User")
}

if (Test-Path $InstallDir) {
    # Schedule removal after this script exits so Uninstall.ps1 itself can be deleted cleanly
    Start-Process -WindowStyle Hidden -FilePath "cmd.exe" -ArgumentList "/C timeout /t 2 /nobreak >nul & rmdir /s /q `"$InstallDir`""
}

Write-Host "Catbot V2 has been uninstalled. Your chats and bots in $env:LOCALAPPDATA\CatbotV2 were preserved." -ForegroundColor Green
