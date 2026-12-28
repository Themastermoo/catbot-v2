# Installs Catbot V2 on Windows into %LOCALAPPDATA%\CatbotV2\versions\<version>\
# Keeps previous versions side by side for rollback and creates Desktop + Start Menu shortcuts.
$ErrorActionPreference = "Stop"
$Src = Join-Path $PSScriptRoot "app"
$VerJson = Get-Content (Join-Path $Src "version.json") -Raw | ConvertFrom-Json
$Version = $VerJson.version

$Root = Join-Path $env:LOCALAPPDATA "CatbotV2"
$VerDir = Join-Path $Root "versions\$Version"
New-Item -ItemType Directory -Force -Path $VerDir | Out-Null
Copy-Item -Path "$Src\*" -Destination $VerDir -Recurse -Force

$Exe = Join-Path $VerDir "CatbotV2.exe"
@{ current = $Version; exe = $Exe; installed_at = (Get-Date).ToString("o") } | ConvertTo-Json | Set-Content (Join-Path $Root "current.json")

$Wsh = New-Object -ComObject WScript.Shell
foreach ($Dir in @([Environment]::GetFolderPath("Desktop"), (Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"))) {
    $Lnk = $Wsh.CreateShortcut((Join-Path $Dir "Catbot V2.lnk"))
    $Lnk.TargetPath = $Exe
    $Lnk.WorkingDirectory = $VerDir
    $Lnk.Description = "Catbot V2 — Local-First AI Assistant"
    $Lnk.Save()
}

Write-Host "Installed Catbot V2 $Version to $VerDir" -ForegroundColor Cyan
Start-Process $Exe
