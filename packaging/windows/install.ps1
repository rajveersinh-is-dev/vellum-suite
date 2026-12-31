# Vellum Suite — Windows Installer Helper (Per-User, No Admin Required)
# Copies all 10 standalone Vellum Suite executables, creates Start Menu shortcuts,
# and registers an uninstaller script under %LOCALAPPDATA%\Programs\VellumSuite.

param(
    [string]$SourceDir = $PSScriptRoot,
    [string]$InstallDir = "$env:LOCALAPPDATA\Programs\VellumSuite",
    [switch]$Uninstall
)

$ErrorActionPreference = "Stop"

$Apps = @(
    @{ Exe = "vellum-write.exe"; Name = "Vellum Write"; Desc = "Offline Word Processor" },
    @{ Exe = "vellum-grid.exe";  Name = "Vellum Grid";  Desc = "Offline Spreadsheet" },
    @{ Exe = "vellum-deck.exe";  Name = "Vellum Deck";  Desc = "Offline Presentations" },
    @{ Exe = "vellum-base.exe";  Name = "Vellum Base";  Desc = "Offline Relational Database" },
    @{ Exe = "vellum-note.exe";  Name = "Vellum Note";  Desc = "Offline Notebooks" },
    @{ Exe = "vellum-press.exe"; Name = "Vellum Press"; Desc = "Offline Desktop Publishing" },
    @{ Exe = "vellum-flow.exe";  Name = "Vellum Flow";  Desc = "Offline Diagramming" },
    @{ Exe = "vellum-plan.exe";  Name = "Vellum Plan";  Desc = "Offline Project & Gantt" },
    @{ Exe = "vellum-mail.exe";  Name = "Vellum Mail";  Desc = "Offline Mail, Calendar & Tasks" },
    @{ Exe = "vellum-form.exe";  Name = "Vellum Form";  Desc = "Offline Forms & Surveys" }
)

$StartMenuDir = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Vellum Suite"

if ($Uninstall) {
    if (Test-Path $StartMenuDir) {
        Remove-Item -Recurse -Force $StartMenuDir
        Write-Host "Removed Start Menu shortcuts: $StartMenuDir"
    }
    if (Test-Path $InstallDir) {
        Remove-Item -Recurse -Force $InstallDir
        Write-Host "Removed install directory: $InstallDir"
    }
    Write-Host "Vellum Suite uninstalled."
    exit 0
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
New-Item -ItemType Directory -Force -Path $StartMenuDir | Out-Null

$WshShell = New-Object -ComObject WScript.Shell
$Installed = 0

foreach ($App in $Apps) {
    $Src = Join-Path $SourceDir $App.Exe
    if (-not (Test-Path $Src)) {
        Write-Warning "Skipping missing binary: $Src"
        continue
    }
    $Dst = Join-Path $InstallDir $App.Exe
    Copy-Item -Path $Src -Destination $Dst -Force

    $Lnk = $WshShell.CreateShortcut((Join-Path $StartMenuDir "$($App.Name).lnk"))
    $Lnk.TargetPath = $Dst
    $Lnk.WorkingDirectory = $InstallDir
    $Lnk.Description = $App.Desc
    $Lnk.Save()
    $Installed++
}

Copy-Item -Path $MyInvocation.MyCommand.Path -Destination (Join-Path $InstallDir "install.ps1") -Force

$UninstallLnk = $WshShell.CreateShortcut((Join-Path $StartMenuDir "Uninstall Vellum Suite.lnk"))
$UninstallLnk.TargetPath = "powershell.exe"
$UninstallLnk.Arguments = "-ExecutionPolicy Bypass -File `"$InstallDir\install.ps1`" -Uninstall"
$UninstallLnk.WorkingDirectory = $InstallDir
$UninstallLnk.Description = "Uninstall Vellum Suite"
$UninstallLnk.Save()

Write-Host "Installed $Installed Vellum Suite applications to $InstallDir"
Write-Host "Start Menu shortcuts created under $StartMenuDir"
