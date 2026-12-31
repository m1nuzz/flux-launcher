[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Installer,
    [Parameter(Mandatory = $true)]
    [string]$ExpectedExe,
    [Parameter(Mandatory = $true)]
    [string]$WorkDirectory
)

$ErrorActionPreference = "Stop"
$runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$runValueName = "Flux Launcher CN"
$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{03BBAE09-3528-4CD6-A941-5553ABD33A6C}_is1"

Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class FluxStartupSmokeNative {
    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    public static extern int ExtractIconEx(string lpszFile, int nIconIndex, IntPtr[] phiconLarge, IntPtr[] phiconSmall, int nIcons);
}
"@

function Get-StartupCommand {
    return (Get-ItemProperty -Path $runKey -Name $runValueName -ErrorAction SilentlyContinue).$runValueName
}

function Get-UninstallDisplayVersion {
    $uninstallEntry = Get-ItemProperty -Path $uninstallKey -ErrorAction SilentlyContinue
    if ($null -eq $uninstallEntry) {
        throw "Uninstall registry entry was not found at $uninstallKey"
    }
    $displayVersion = [string]$uninstallEntry.DisplayVersion
    if ([string]::IsNullOrWhiteSpace($displayVersion)) {
        throw "Uninstall registry entry does not contain DisplayVersion: $uninstallKey"
    }
    return $displayVersion
}

function Assert-NoStartupEntry {
    $startupCommand = Get-StartupCommand
    if ($null -ne $startupCommand -and $startupCommand -ne "") {
        throw "Startup registry entry unexpectedly exists: $startupCommand"
    }
}

function Invoke-SilentInstall {
    param(
        [Parameter(Mandatory = $true)]
        [string]$InstallRoot,
        [Parameter(Mandatory = $true)]
        [string]$LogPath,
        [string[]]$AdditionalArguments = @(),
        [switch]$ExpectRejection
    )

    New-Item -ItemType Directory -Force -Path $InstallRoot | Out-Null
    $arguments = @(
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/LOG=$LogPath",
        "/DIR=$InstallRoot"
    ) + $AdditionalArguments
    $process = Start-Process `
        -FilePath $installerPath `
        -ArgumentList $arguments `
        -WorkingDirectory $workRoot `
        -Wait `
        -PassThru
    $exitCode = [int]$process.ExitCode
    Write-Host "Installer exit code for $InstallRoot`: $exitCode"
    if ($ExpectRejection) {
        if ($exitCode -eq 0) {
            throw "Installer unexpectedly accepted a same-version reinstall into $InstallRoot"
        }
        Write-Host "Same-version reinstall was rejected for $InstallRoot with exit code $exitCode."
        return
    }
    if ($exitCode -ne 0) {
        if (Test-Path $LogPath) {
            Get-Content $LogPath
        }
        throw "Installer exited with code $exitCode"
    }
}

function Get-InstalledExecutable {
    param(
        [Parameter(Mandatory = $true)]
        [string]$InstallRoot
    )

    $installedExe = Join-Path $InstallRoot "flux-launcher.exe"
    if (-not (Test-Path $installedExe)) {
        throw "Installed executable was not found at $installedExe"
    }
    return $installedExe
}

function Assert-InstallerConfiguration {
    $installerScriptPath = Join-Path $PSScriptRoot "..\packaging\installer\FluxLauncher.iss"
    $iconPath = Join-Path $PSScriptRoot "..\packaging\installer\flux-launcher.ico"
    if (-not (Test-Path $installerScriptPath)) {
        throw "Installer script was not found at $installerScriptPath"
    }
    if (-not (Test-Path $iconPath)) {
        throw "Flux Launcher icon resource was not found at $iconPath"
    }
    $installerScript = Get-Content -Path $installerScriptPath -Raw
    $requiredDirectives = @(
        '[Tasks]',
        'Name: "startup"; Description: "{cm:StartupTask}"; GroupDescription: "{cm:StartupTaskGroup}"',
        '[Run]',
        'Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchNow}"; Flags: nowait postinstall skipifsilent',
        '[UninstallRun]',
        'Filename: "{app}\{#AppExeName}"; Parameters: "--shutdown"; Flags: waituntilterminated skipifdoesntexist; RunOnceId: "FluxLauncherShutdown"',
        '[UninstallDelete]',
        'Type: filesandordirs; Name: "{app}"',
        'Type: filesandordirs; Name: "{group}"',
        'Type: filesandordirs; Name: "{userappdata}\FluxLauncherCN"',
        'Type: filesandordirs; Name: "{userappdata}\FluxLauncher"',
        'Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked',
        'Name: "{autodesktop}\Flux Launcher CN"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\flux-launcher.ico"; IconIndex: 0; Tasks: desktopicon',
        'IconFilename: "{app}\flux-launcher.ico"; IconIndex: 0'
    )
    foreach ($directive in $requiredDirectives) {
        if (-not $installerScript.Contains($directive)) {
            throw "Installer directive is missing: $directive"
        }
    }
    foreach ($directive in @(
        'LanguageDetectionMethod=uilanguage',
        'SetupIconFile=flux-launcher.ico',
        'Name: "english"; MessagesFile: "compiler:Default.isl"',
        'Name: "chinesesimplified"; MessagesFile: "languages\ChineseSimplified.isl"',
        'english.StartupTask=Start Flux Launcher CN automatically with Windows',
        'chinesesimplified.StartupTask=随 Windows 自动启动 Flux Launcher CN',
        'english.LaunchNow=Launch Flux Launcher CN now',
        'chinesesimplified.LaunchNow=立即启动 Flux Launcher CN',
        'english.SameVersionInstalled=Flux Launcher CN version %1 is already installed. Uninstall it before running this installer again.',
        'chinesesimplified.SameVersionInstalled=Flux Launcher CN %1 版本已安装。请先卸载现有版本，再运行此安装程序。',
        "RegQueryStringValue(HKEY_AUTO, UninstallKey, 'DisplayVersion', InstalledVersion) and",
        'function InitializeSetup(): Boolean;',
        'procedure InitializeWizard();',
        'function PrepareToInstall(var NeedsRestart: Boolean): String;',
        'if not WizardSilent and',
        'if WizardSilent then',
        'CustomMessage(',
        'Abort;'
    )) {
        if (-not $installerScript.Contains($directive)) {
            throw "Installer localization directive is missing: $directive"
        }
    }
    $translationPath = Join-Path $PSScriptRoot "..\packaging\installer\languages\ChineseSimplified.isl"
    $translationLicensePath = Join-Path $PSScriptRoot "..\packaging\installer\languages\LICENSE-ChineseSimplified-MIT.txt"
    if (-not (Test-Path -LiteralPath $translationPath -PathType Leaf)) {
        throw "Bundled Simplified Chinese Inno messages were not found: $translationPath"
    }
    if (-not (Test-Path -LiteralPath $translationLicensePath -PathType Leaf)) {
        throw "Bundled Inno translation license was not found: $translationLicensePath"
    }
    $translation = Get-Content -Path $translationPath -Raw
    foreach ($entry in @('LanguageName=简体中文', 'LanguageID=$0804', '[Messages]', '[CustomMessages]', 'AdditionalIcons=附加快捷方式：', 'CreateDesktopIcon=创建桌面快捷方式(&D)')) {
        if (-not $translation.Contains($entry)) {
            throw "Simplified Chinese Inno message entry is missing: $entry"
        }
    }
}

function Assert-InstalledHash {
    param(
        [Parameter(Mandatory = $true)]
        [string]$InstalledExe
    )

    $installedHash = (Get-FileHash -Algorithm SHA256 $InstalledExe).Hash
    $expectedHash = (Get-FileHash -Algorithm SHA256 $expectedExePath).Hash
    if ($installedHash -ne $expectedHash) {
        throw "Installed executable hash mismatch: expected $expectedHash, got $installedHash"
    }
}

function Assert-StartMenuShortcutIcon {
    param(
        [Parameter(Mandatory = $true)]
        [string]$InstalledExe
    )

    $startMenuRoot = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
    $shortcut = Get-ChildItem -Path $startMenuRoot -Filter "Flux Launcher CN.lnk" -File -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $shortcut) {
        throw "Flux Launcher Start Menu shortcut was not created"
    }
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut($shortcut.FullName)
    if ($link.TargetPath -ne $InstalledExe) {
        throw "Start Menu shortcut target mismatch: expected $InstalledExe, got $($link.TargetPath)"
    }
    if ($link.IconLocation -notmatch "flux-launcher\.ico") {
        throw "Start Menu shortcut does not reference flux-launcher.ico: $($link.IconLocation)"
    }
    Write-Host "Start Menu shortcut smoke passed: target and Flux Launcher icon are correct."
    return $shortcut.FullName
}

function Get-DesktopShortcutPath {
    return (Join-Path ([Environment]::GetFolderPath('Desktop')) "Flux Launcher CN.lnk")
}

function Assert-EmbeddedExecutableIcon {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Executable
    )

    # 资源管理器为“发送到桌面”这类手动创建的快捷方式从目标 exe 的嵌入图标取图标，
    # exe 没有图标资源时这些快捷方式会显示空白图标；安装器显式引用 .ico 只能覆盖
    # 它自己创建的开始菜单快捷方式。
    $iconCount = [FluxStartupSmokeNative]::ExtractIconEx($Executable, 0, $null, $null, 0)
    if ($iconCount -lt 1) {
        throw "Executable carries no embedded icon resource, so a manually created desktop shortcut cannot show the Flux Launcher icon: $Executable"
    }
    Write-Host "Embedded icon smoke passed: $Executable exposes $iconCount icon resource(s) for manually created shortcuts."
}

function Assert-DesktopShortcut {
    param(
        [Parameter(Mandatory = $true)]
        [string]$InstalledExe,
        [Parameter(Mandatory = $true)]
        [bool]$Expected,
        # 安装前该快捷方式是否已存在。默认安装不应改变这个状态，也不能因为机器上
        # 预先存在手动创建的快捷方式就判定失败。
        [bool]$BaselineExists = $false
    )

    $shortcutPath = Get-DesktopShortcutPath
    $exists = Test-Path $shortcutPath

    if ($Expected -and -not $exists) {
        throw "Desktop shortcut was not created although the desktopicon task was selected: $shortcutPath"
    }
    if (-not $Expected -and $exists -and -not $BaselineExists) {
        throw "Desktop shortcut was created although the desktopicon task is unchecked by default: $shortcutPath"
    }
    if (-not $exists) {
        Write-Host "Desktop shortcut smoke passed: no desktop shortcut exists unless the optional task is selected."
        return $shortcutPath
    }
    if (-not $Expected) {
        Write-Host "Desktop shortcut smoke passed: the default installation left the pre-existing shortcut untouched."
        return $shortcutPath
    }

    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut($shortcutPath)
    if ($link.TargetPath -ne $InstalledExe) {
        throw "Desktop shortcut target mismatch: expected $InstalledExe, got $($link.TargetPath)"
    }
    if ($link.IconLocation -notmatch "flux-launcher\.ico") {
        throw "Desktop shortcut does not reference flux-launcher.ico: $($link.IconLocation)"
    }
    Write-Host "Desktop shortcut smoke passed: the optional task created a shortcut with the correct target and icon."
    return $shortcutPath
}

function Wait-PathGone {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path,
        [Parameter(Mandatory = $true)]
        [string]$Description
    )

    for ($attempt = 0; $attempt -lt 30; $attempt++) {
        if (-not (Test-Path $Path)) {
            return
        }
        Start-Sleep -Milliseconds 250
    }
    throw "$Description still exists after uninstall: $Path"
}

function Invoke-SilentUninstall {
    param(
        [Parameter(Mandatory = $true)]
        [string]$InstallRoot,
        [Parameter(Mandatory = $true)]
        [string]$ShortcutPath,
        [Parameter(Mandatory = $true)]
        [string]$UserDataRoot,
        [System.Diagnostics.Process]$LiveProcess
    )

    $uninstaller = Get-ChildItem -Path $InstallRoot -Filter "unins*.exe" -File | Select-Object -First 1
    if ($null -eq $uninstaller) {
        throw "Inno Setup uninstaller was not found in $InstallRoot"
    }
    $process = Start-Process `
        -FilePath $uninstaller.FullName `
        -ArgumentList @("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART") `
        -Wait `
        -PassThru
    $exitCode = [int]$process.ExitCode
    Write-Host "Uninstaller exit code for $InstallRoot`: $exitCode"
    if ($exitCode -ne 0) {
        throw "Uninstaller exited with code $exitCode"
    }
    if ($null -ne $LiveProcess) {
        $LiveProcess.Refresh()
        if (-not $LiveProcess.HasExited) {
            if (-not $LiveProcess.WaitForExit(5000)) {
                throw "Flux Launcher process was still running after uninstaller returned"
            }
        }
        Write-Host "Uninstall shutdown order passed: Flux Launcher exited before file deletion checks."
    }
    Wait-PathGone -Path $InstallRoot -Description "Install directory"
    Wait-PathGone -Path $ShortcutPath -Description "Start Menu shortcut"
    Wait-PathGone -Path $UserDataRoot -Description "Flux Launcher user data"
}

function Assert-StartupLaunchIsHidden {
    param(
        [Parameter(Mandatory = $true)]
        [string]$InstalledExe
    )

    $process = Start-Process -FilePath $InstalledExe -ArgumentList @("--startup") -PassThru
    try {
        Start-Sleep -Seconds 3
        if ($process.HasExited) {
            throw "Startup-mode process exited before smoke verification"
        }
        $process.Refresh()
        $handle = $process.MainWindowHandle
        if ($handle -ne [IntPtr]::Zero -and [FluxStartupSmokeNative]::IsWindowVisible($handle)) {
            throw "Startup-mode process exposed a visible launcher window after --startup"
        }
        Write-Host "Startup-mode smoke passed: process is running without a visible launcher window."
    }
    finally {
        if (-not $process.HasExited) {
            Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
        }
    }
}

New-Item -ItemType Directory -Force -Path $WorkDirectory | Out-Null
$workRoot = (Resolve-Path $WorkDirectory).Path
$installerPath = (Resolve-Path $Installer).Path
$expectedExePath = (Resolve-Path $ExpectedExe).Path
$defaultInstallRoot = Join-Path $workRoot "installed-default"
$disabledInstallRoot = Join-Path $workRoot "installed-disabled"
$desktopInstallRoot = Join-Path $workRoot "installed-desktop"
$userDataRoot = Join-Path $env:APPDATA "FluxLauncher"
$defaultLogPath = Join-Path $workRoot "installer-default.log"
$rejectedReinstallLogPath = Join-Path $workRoot "installer-same-version-reinstall.log"
$disabledLogPath = Join-Path $workRoot "installer-disabled.log"
$desktopLogPath = Join-Path $workRoot "installer-desktop.log"
$originalStartupCommand = Get-StartupCommand
$desktopShortcutExistsBefore = Test-Path (Get-DesktopShortcutPath)
$desktopShortcutBackup = Join-Path $workRoot "desktop-shortcut-backup.lnk"

Assert-InstallerConfiguration

try {
    # Earlier UI capture steps may launch Flux and leave a Run entry behind. Isolate this
    # installer test and restore the runner's original value in the finally block.
    Remove-ItemProperty -Path $runKey -Name $runValueName -ErrorAction SilentlyContinue
    Assert-NoStartupEntry

    # The normal installer path must keep startup enabled by default and expose a selectable task.
    Invoke-SilentInstall -InstallRoot $defaultInstallRoot -LogPath $defaultLogPath
    $defaultInstalledExe = Get-InstalledExecutable -InstallRoot $defaultInstallRoot
    Assert-InstalledHash -InstalledExe $defaultInstalledExe
    $defaultShortcutPath = Assert-StartMenuShortcutIcon -InstalledExe $defaultInstalledExe
    Assert-EmbeddedExecutableIcon -Executable $defaultInstalledExe
    $null = Assert-DesktopShortcut -InstalledExe $defaultInstalledExe -Expected $false -BaselineExists $desktopShortcutExistsBefore
    New-Item -ItemType Directory -Force -Path $userDataRoot | Out-Null
    Set-Content -Path (Join-Path $userDataRoot "settings.json") -Value '{"smoke":true}' -NoNewline
    $defaultStartupCommand = Get-StartupCommand
    if ($defaultStartupCommand -notmatch [regex]::Escape($defaultInstalledExe)) {
        throw "Default installation did not create a startup value targeting the installed executable: $defaultStartupCommand"
    }
    if ($defaultStartupCommand -notmatch "--startup") {
        throw "Default startup registry value does not use hidden startup mode: $defaultStartupCommand"
    }

    # 同版本重复安装必须被静默拒绝，且不能改写已安装的可执行文件、卸载版本或启动项。
    $displayVersionBeforeReinstall = Get-UninstallDisplayVersion
    $installedHashBeforeReinstall = (Get-FileHash -Algorithm SHA256 -LiteralPath $defaultInstalledExe).Hash
    Invoke-SilentInstall `
        -InstallRoot $defaultInstallRoot `
        -LogPath $rejectedReinstallLogPath `
        -ExpectRejection
    $installedHashAfterReinstall = (Get-FileHash -Algorithm SHA256 -LiteralPath $defaultInstalledExe).Hash
    if ($installedHashAfterReinstall -ne $installedHashBeforeReinstall) {
        throw "Installed executable hash changed after rejected same-version reinstall: expected $installedHashBeforeReinstall, got $installedHashAfterReinstall"
    }
    Assert-InstalledHash -InstalledExe $defaultInstalledExe
    $displayVersionAfterReinstall = Get-UninstallDisplayVersion
    if ($displayVersionAfterReinstall -ne $displayVersionBeforeReinstall) {
        throw "Uninstall DisplayVersion changed after rejected same-version reinstall: expected $displayVersionBeforeReinstall, got $displayVersionAfterReinstall"
    }
    $startupCommandAfterReinstall = Get-StartupCommand
    if ($startupCommandAfterReinstall -ne $defaultStartupCommand) {
        throw "Startup registry value changed after rejected same-version reinstall: expected $defaultStartupCommand, got $startupCommandAfterReinstall"
    }
    Write-Host "Same-version reinstall rejection smoke passed: non-zero exit code, unchanged executable hash, DisplayVersion, and startup value."

    Assert-StartupLaunchIsHidden -InstalledExe $defaultInstalledExe
    # Keep a real installed Flux process alive while invoking the uninstaller.
    # The [UninstallRun] --shutdown entry must stop this process before the
    # uninstaller is allowed to remove its executable and install directory.
    $liveProcess = Start-Process -FilePath $defaultInstalledExe -ArgumentList @("--startup") -PassThru
    try {
        Start-Sleep -Seconds 3
        $liveProcess.Refresh()
        if ($liveProcess.HasExited) {
            throw "Live Flux Launcher process exited before uninstall-order smoke"
        }
        Invoke-SilentUninstall `
            -InstallRoot $defaultInstallRoot `
            -ShortcutPath $defaultShortcutPath `
            -UserDataRoot $userDataRoot `
            -LiveProcess $liveProcess
    }
    finally {
        if ($null -ne $liveProcess) {
            $liveProcess.Refresh()
            if (-not $liveProcess.HasExited) {
                Stop-Process -Id $liveProcess.Id -Force -ErrorAction SilentlyContinue
            }
        }
    }
    Assert-NoStartupEntry

    # /TASKS=!startup models the user clearing the default-checked installer checkbox.
    Invoke-SilentInstall `
        -InstallRoot $disabledInstallRoot `
        -LogPath $disabledLogPath `
        -AdditionalArguments @("/TASKS=!startup")
    $disabledInstalledExe = Get-InstalledExecutable -InstallRoot $disabledInstallRoot
    Assert-InstalledHash -InstalledExe $disabledInstalledExe
    $disabledShortcutPath = Assert-StartMenuShortcutIcon -InstalledExe $disabledInstalledExe
    Assert-NoStartupEntry
    Invoke-SilentUninstall `
        -InstallRoot $disabledInstallRoot `
        -ShortcutPath $disabledShortcutPath `
        -UserDataRoot $userDataRoot
    Assert-NoStartupEntry

    # /TASKS=desktopicon models the user selecting the optional desktop shortcut.
    # Selecting it also proves the shortcut uses the installed executable and the
    # Flux Launcher icon rather than the generic Windows default.
    if ($desktopShortcutExistsBefore) {
        # 该步骤会覆盖并随后删除同名桌面快捷方式。机器上原本存在的快捷方式在
        # finally 中恢复，避免本地运行时破坏开发者自己的桌面状态。
        Copy-Item -LiteralPath (Get-DesktopShortcutPath) -Destination $desktopShortcutBackup -Force
    }
    Invoke-SilentInstall `
        -InstallRoot $desktopInstallRoot `
        -LogPath $desktopLogPath `
        -AdditionalArguments @("/TASKS=desktopicon")
    $desktopInstalledExe = Get-InstalledExecutable -InstallRoot $desktopInstallRoot
    Assert-InstalledHash -InstalledExe $desktopInstalledExe
    Assert-EmbeddedExecutableIcon -Executable $desktopInstalledExe
    $desktopShortcutPath = Assert-DesktopShortcut -InstalledExe $desktopInstalledExe -Expected $true
    $desktopStartMenuShortcutPath = Assert-StartMenuShortcutIcon -InstalledExe $desktopInstalledExe
    Invoke-SilentUninstall `
        -InstallRoot $desktopInstallRoot `
        -ShortcutPath $desktopStartMenuShortcutPath `
        -UserDataRoot $userDataRoot
    Wait-PathGone -Path $desktopShortcutPath -Description "Desktop shortcut"

    Write-Host "Installer smoke passed: default startup enabled, same-version reinstall rejection preserving installed executable, uninstall DisplayVersion, and startup entry, startup opt-out, hidden --startup mode, hash validation, embedded exe icon for manually created shortcuts, optional desktop shortcut creation and removal, live-process shutdown before uninstall deletion, full install-root cleanup, Start Menu cleanup, user-data cleanup, and uninstall cleanup."
}
finally {
    if ($desktopShortcutExistsBefore -and (Test-Path $desktopShortcutBackup)) {
        Copy-Item -LiteralPath $desktopShortcutBackup -Destination (Get-DesktopShortcutPath) -Force
        Write-Host "Restored the desktop shortcut that existed before the smoke run."
    }
    if ($null -eq $originalStartupCommand -or $originalStartupCommand -eq "") {
        Remove-ItemProperty -Path $runKey -Name $runValueName -ErrorAction SilentlyContinue
    }
    else {
        if (-not (Test-Path $runKey)) {
            New-Item -Path $runKey -Force | Out-Null
        }
        New-ItemProperty -Path $runKey -Name $runValueName -Value $originalStartupCommand -PropertyType String -Force | Out-Null
    }
}
