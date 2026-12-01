$ErrorActionPreference = "Stop"
$repoRoot = Split-Path $PSScriptRoot -Parent
$extensionSource = Join-Path $repoRoot "native\windows-shell-extension\src\generated.rs"
$installerHook = Join-Path $repoRoot "packaging\windows\nsis-context-menu.nsh"
$installerActions = Join-Path $repoRoot "packaging\windows\nsis-shell-actions.generated.nsh"
$quickActionSource = Join-Path $repoRoot "src-tauri\src\quick_action.rs"
$shellActionManifestPath = Join-Path $repoRoot "manifests\shell-actions.json"
$extensionHandler = Join-Path $repoRoot "native\windows-shell-extension\src\lib.rs"
$batchBuild = Join-Path $repoRoot "scripts\build.bat"
$staticBuild = Join-Path $repoRoot "scripts\build-windows-static.ps1"
$portableIntegration = Get-Content -Raw (Join-Path $repoRoot "src-tauri\src\platform\windows_shell_integration.rs")
$extensionArtifact = Join-Path $repoRoot "target\windows-shell-extension\zmanager-shell-extension.dll"

$rust = Get-Content -Raw $extensionSource
$nsis = (Get-Content -Raw $installerHook) + (Get-Content -Raw $installerActions)
$quickAction = Get-Content -Raw $quickActionSource
$shellActionManifest = Get-Content -Raw $shellActionManifestPath | ConvertFrom-Json
$handler = Get-Content -Raw $extensionHandler
$batch = Get-Content -Raw $batchBuild
$static = Get-Content -Raw $staticBuild
$msixTargetGuard = Get-Content -Raw (Join-Path $PSScriptRoot "assert-windows-msix-install-target.ps1")

# Keep the NSIS package identity stable for in-place updates while presenting
# both migrated shortcuts with the branded name.
$tauriConfig = Get-Content -Raw (Join-Path $repoRoot "src-tauri\tauri.conf.json") | ConvertFrom-Json
if ($tauriConfig.productName -ne "zmanager-desktop" -or
    -not $nsis.Contains('!define ZM_START_MENU_SHORTCUT "ZManager.lnk"') -or
    -not $nsis.Contains('!define ZM_DESKTOP_SHORTCUT "ZManager.lnk"') -or
    -not $nsis.Contains('Function ZM_MIGRATE_DESKTOP_SHORTCUT') -or
    -not $nsis.Contains('Function .onGUIEnd') -or
    -not $nsis.Contains('Call ZM_MIGRATE_DESKTOP_SHORTCUT') -or
    -not $nsis.Contains('!insertmacro IsShortcutTarget "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${ZM_EXE_NAME}"') -or
    -not $nsis.Contains('Rename "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$SMPROGRAMS\${ZM_START_MENU_SHORTCUT}"') -or
    -not $nsis.Contains('!insertmacro IsShortcutTarget "$SMPROGRAMS\${ZM_START_MENU_SHORTCUT}" "$INSTDIR\${ZM_EXE_NAME}"') -or
    -not $nsis.Contains('Delete "$SMPROGRAMS\${ZM_START_MENU_SHORTCUT}"') -or
    -not $nsis.Contains('!insertmacro IsShortcutTarget "$DESKTOP\zmanager-desktop.lnk" "$INSTDIR\${ZM_EXE_NAME}"') -or
    -not $nsis.Contains('Rename "$DESKTOP\zmanager-desktop.lnk" "$DESKTOP\${ZM_DESKTOP_SHORTCUT}"') -or
    -not $nsis.Contains('!insertmacro IsShortcutTarget "$DESKTOP\${ZM_DESKTOP_SHORTCUT}" "$INSTDIR\${ZM_EXE_NAME}"') -or
    -not $nsis.Contains('Delete "$DESKTOP\${ZM_DESKTOP_SHORTCUT}"')) {
    throw "NSIS Start Menu and desktop shortcuts must migrate to ZManager while retaining the existing product identity for upgrades and uninstall."
}
if (-not $msixTargetGuard.Contains('Uninstall\zmanager-desktop') -or
    -not $msixTargetGuard.Contains('Join-Path $installLocation "zmanager-desktop.exe"')) {
    throw "The MSIX install guard must detect the current Tauri NSIS uninstall key and validate its executable before blocking a switch."
}
$preUninstallHook = [regex]::Match($nsis, '(?s)!macro NSIS_HOOK_PREUNINSTALL(.*?)!macroend').Groups[1].Value
$postUninstallHook = [regex]::Match($nsis, '(?s)!macro NSIS_HOOK_POSTUNINSTALL(.*?)!macroend').Groups[1].Value
if (-not $postUninstallHook.Contains('${If} $UpdateMode != 1') -or
    -not $postUninstallHook.Contains('Delete "$SMPROGRAMS\${ZM_START_MENU_SHORTCUT}"') -or
    -not $postUninstallHook.Contains('Delete "$DESKTOP\${ZM_DESKTOP_SHORTCUT}"') -or
    $preUninstallHook.Contains('${ZM_START_MENU_SHORTCUT}') -or
    $preUninstallHook.Contains('${ZM_DESKTOP_SHORTCUT}')) {
    throw "Branded shortcuts must be removed only after a successful non-update uninstall, not before the running-app check or during updates."
}

$rustRootIds = [regex]::Matches($rust, 'const (?:ARCHIVE_ROOT_CLSID|CREATE_ROOT_CLSID): GUID = GUID::from_u128\(0x([0-9a-fA-F_]+)\)') |
    ForEach-Object { $_.Groups[1].Value.Replace('_', '').ToLowerInvariant() } |
    Sort-Object -Unique
$nsisRootIds = [regex]::Matches($nsis, '!define ZM_(?:ARCHIVE_ROOT|CREATE_ROOT)_CLSID "\{([0-9A-Fa-f-]+)\}"') |
    ForEach-Object { $_.Groups[1].Value.Replace('-', '').ToLowerInvariant() } |
    Sort-Object -Unique

if ($rustRootIds.Count -ne 2) {
    throw "Expected 2 root COM class IDs in the shell extension, found $($rustRootIds.Count)."
}
if (Compare-Object $rustRootIds $nsisRootIds) {
    throw "Shell extension and NSIS root COM class IDs have drifted."
}
if ($quickAction.Contains('QUICK_ACTION_BURST_DEBOUNCE') -or $quickAction.Contains('pending_creates')) {
    throw "Timing-based quick-action coalescing must not return."
}
if (-not $nsis.Contains('shellex\ContextMenuHandlers\${ZM_CLASSIC_CONTEXT_MENU_KEY}') -or
    -not $nsis.Contains('ZM_REGISTER_CLASSIC_CONTEXT_MENU_HANDLER "*"') -or
    -not $nsis.Contains('ZM_REGISTER_CLASSIC_CONTEXT_MENU_HANDLER "Directory"') -or
    -not $nsis.Contains('ZM_REGISTER_CLASSIC_CONTEXT_MENU_HANDLER "Folder"')) {
    throw "Selected-item quick actions are not registered through the classic ContextMenuHandlers contract for *, Directory and Folder."
}

$ownerGuard = [regex]::Match($nsis, '(?s)!macro ZM_INSPECT_SHELL_REGISTRATION_OWNER.*?!macroend').Value
$postInstallHook = [regex]::Match($nsis, '(?s)!macro NSIS_HOOK_POSTINSTALL(.*?)!macroend').Groups[1].Value
if (-not $nsis.Contains('CreateMutexW(p 0, i 0, w "Local\ZManagerShellIntegration") p .r9') -or
    -not $nsis.Contains('StrCpy $ZM_ShellIntegrationMutex $9') -or
    -not $nsis.Contains('WaitForSingleObject(p $ZM_ShellIntegrationMutex, i 30000)') -or
    -not $ownerGuard.Contains('CLSID\${ZM_CREATE_ROOT_CLSID}\InprocServer32') -or
    -not $ownerGuard.Contains('CLSID\${ZM_ARCHIVE_ROOT_CLSID}\InprocServer32') -or
    -not $ownerGuard.Contains('Directory\shellex\ContextMenuHandlers\${ZM_CLASSIC_CONTEXT_MENU_KEY}') -or
    -not $postInstallHook.Contains('StrCmp $ZM_ShellRegistrationEnabled "1" zm_postinstall_take_shell_owner') -or
    -not $postInstallHook.Contains('MessageBox MB_YESNO|MB_ICONQUESTION') -or
    -not $postInstallHook.Contains('WriteRegStr HKCU "Software\ZManager\ShellIntegration" "PreviousOwnerDll"') -or
    -not $postInstallHook.Contains('IfSilent zm_postinstall_preserve_shell_owner') -or
    -not $postInstallHook.Contains('zm_postinstall_take_shell_owner') -or
    -not $preUninstallHook.Contains('ZM_REGISTER_SHARED_SHELL_ENTRIES') -or
    -not $preUninstallHook.Contains('PreviousOwnerRequestVersion') -or
    -not $preUninstallHook.Contains('zm_uninstall_keep_restored_owner_metadata') -or
    -not $nsis.Contains('StrCmp $ZM_ShellRegistrationEnabled "1" 0 zm_shell_extension_skip_global_protocol_write') -or
    -not $nsis.Contains('StrCmp $ZM_ShellRegistrationEnabled "1" 0 zm_shell_cleanup_done_${SUFFIX}') -or
    -not $preUninstallHook.Contains('StrCmp $ZM_ShellRegistrationEnabled "1" 0 zm_uninstall_preserve_shared_shell_owner') -or
    -not $preUninstallHook.Contains('!insertmacro ZM_DELETE_OR_SCHEDULE_LOCKED_FILE "$INSTDIR\${ZM_SHELL_EXTENSION_NAME}" CURRENT')) {
    throw "NSIS must serialize shared registration changes and preserve another or inconsistent owner's registrations while cleaning its own DLL files."
}

# 7-Zip's DllRegisterServer writes the class friendly name, the in-process
# server, the Apartment threading model, and the Approved shell-extension entry.
foreach ($registration in @(
    'WriteRegStr HKCU "Software\Classes\CLSID\${CLSID}" "" "${ZM_SHELL_EXTENSION_DESCRIPTION}"',
    'WriteRegStr HKCU "Software\Classes\CLSID\${CLSID}\InprocServer32" "" "$INSTDIR\${ZM_SHELL_EXTENSION_NAME}"',
    'WriteRegStr HKCU "Software\Classes\CLSID\${CLSID}\InprocServer32" "ThreadingModel" "Apartment"',
    'WriteRegStr HKLM "${ZM_APPROVED_SHELL_EXTENSIONS_KEY}" "${CLSID}" "${ZM_SHELL_EXTENSION_DESCRIPTION}"',
    'ReadRegStr $R4 HKLM "${ZM_APPROVED_SHELL_EXTENSIONS_KEY}" "${CLSID}"'
)) {
    if (-not $nsis.Contains($registration)) {
        throw "The shell extension COM class registration is missing: $registration"
    }
}

# An undeletable handler image must be staged aside before the installer writes
# the new DLL. Windows may also unlink a mapped image successfully, so protocol
# tracking below covers that case independently of the filename.
if (-not $nsis.Contains('!insertmacro ZM_INSTALL_SHELL_EXTENSION_BINARY') -or
    -not $nsis.Contains('Rename "$INSTDIR\${ZM_SHELL_EXTENSION_NAME}" "$INSTDIR\${ZM_SHELL_EXTENSION_NAME}.old.$ZM_ShellExtensionBackupCounter"') -or
    -not $nsis.Contains('FindFirst $R0 $R1 "$INSTDIR\${ZM_SHELL_EXTENSION_NAME}.old.*"') -or
    -not $nsis.Contains('Delete "$INSTDIR\$R1"')) {
    throw "The installer must stage an undeletable handler DLL aside before writing the new one."
}

# The installer stores the request version associated with the installed DLL.
# A compatible loaded handler stays active until Explorer naturally exits;
# only a protocol break takes the explicit restart path.
if (-not $nsis.Contains('Var /GLOBAL ZM_ShellExtensionWasLocked') -or
    -not $nsis.Contains('Var /GLOBAL ZM_CurrentShellExtensionWasLocked') -or
    -not $nsis.Contains('Var /GLOBAL ZM_PreviousShellActionRequestVersion') -or
    -not $nsis.Contains('Var /GLOBAL ZM_InstalledShellActionRequestVersion') -or
    -not $nsis.Contains('ReadRegDWORD $ZM_PreviousShellActionRequestVersion HKCU "Software\ZManager\ShellIntegration" "PendingLoadedRequestVersion"') -or
    -not $nsis.Contains('WriteRegDWORD HKCU "Software\ZManager\ShellIntegration" "InstalledRequestVersion" ${ZM_SHELL_ACTION_REQUEST_VERSION}') -or
    -not $nsis.Contains('WriteRegDWORD HKCU "Software\ZManager\ShellIntegration" "PendingLoadedRequestVersion" $ZM_PreviousShellActionRequestVersion') -or
    -not $nsis.Contains('!insertmacro ZM_RESTART_EXPLORER_IF_INCOMPATIBLE')) {
    throw "The installer must persist shell-action compatibility and condition restarts on the supported protocol range."
}
# Windows may unlink a mapped DLL successfully while the Explorer image stays
# loaded. Preserve the old protocol both when replacing that pathname and when
# an uninstall is followed by a reinstall with no old filename left to inspect.
if (-not $nsis.Contains('IfFileExists "$INSTDIR\${ZM_SHELL_EXTENSION_NAME}" 0 zm_shell_extension_delete_current_file') -or
    -not $nsis.Contains('StrCpy $ZM_ShellExtensionWasLocked "1"') -or
    -not $nsis.Contains('zm_shell_extension_pending_marker_loaded:') -or
    -not $nsis.Contains('StrCpy $ZM_UninstallShellExtensionWasLocked "1"') -or
    -not $nsis.Contains('zm_uninstall_preserve_shell_protocol') -or
    -not $nsis.Contains('StrCmp "${SUFFIX}" "RESTART" zm_shell_cleanup_delete_legacy_${SUFFIX}') -or
    -not $nsis.Contains('StrCmp "${SUFFIX}" "RESTART" zm_shell_cleanup_delete_backup_${SUFFIX}') -or
    -not $nsis.Contains('StrCmp "${SUFFIX}" "RESTART" zm_shell_cleanup_delete_uninstall_pending_${SUFFIX}')) {
    throw "Potentially loaded shell images must keep their protocol marker across delete-pending and uninstall/reinstall flows."
}
if (-not $nsis.Contains("!define ZM_SHELL_ACTION_REQUEST_VERSION $($shellActionManifest.requestVersion)") -or
    -not $nsis.Contains("!define ZM_MIN_SUPPORTED_SHELL_ACTION_REQUEST_VERSION $($shellActionManifest.minimumSupportedRequestVersion)")) {
    throw "The NSIS compatibility range must match the Rust shell-action request contract."
}
if (-not $nsis.Contains('zm_shell_handler_protocol_compatible') -or
    -not $nsis.Contains('DetailPrint "The loaded ZManager shell handler is compatible') -or
    -not $nsis.Contains('IfSilent zm_explorer_restart_now') -or
    -not $nsis.Contains('MessageBox MB_YESNO')) {
    throw "Compatible updates must defer Explorer refresh while incompatible updates retain the explicit restart path."
}
if (-not $nsis.Contains('IntCmp $ZM_PreviousShellActionRequestVersion ${ZM_MIN_SUPPORTED_SHELL_ACTION_REQUEST_VERSION} zm_shell_handler_protocol_compatible zm_shell_handler_protocol_incompatible zm_shell_handler_check_max') -or
    -not $nsis.Contains('IntCmp $ZM_InstalledShellActionRequestVersion ${ZM_MIN_SUPPORTED_SHELL_ACTION_REQUEST_VERSION} zm_shell_handler_check_current_max zm_shell_handler_protocol_incompatible zm_shell_handler_check_current_max') -or
    -not $nsis.Contains('IntCmp $ZM_PreviousShellActionRequestVersion $ZM_InstalledShellActionRequestVersion zm_shell_extension_keep_previous_protocol zm_shell_extension_keep_previous_protocol zm_shell_extension_use_installed_protocol_for_current')) {
    throw "The minimum protocol version must be inclusive and the oldest loaded protocol must be retained."
}
if ($nsis.Contains('Delete /REBOOTOK "$INSTDIR\${ZM_SHELL_EXTENSION_NAME}.old"')) {
    throw "Shell-handler updates must not schedule a machine reboot."
}
if (-not $nsis.Contains('!macro ZM_DELETE_OR_SCHEDULE_LOCKED_FILE PATH SUFFIX') -or
    -not $nsis.Contains('GetTempFileName $R3 "$INSTDIR"') -or
    -not $nsis.Contains('StrCpy $R3 "$R3.zmanager-uninstall-pending"') -or
    -not $nsis.Contains('MoveFileExW(w "$R3", p 0, i 4) i .r2') -or
    -not $nsis.Contains('WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\RunOnce" "ZManagerShellCleanup"') -or
    -not $nsis.Contains('FindFirst $R0 $R1 "$INSTDIR\*.zmanager-uninstall-pending"') -or
    -not $nsis.Contains('!insertmacro ZM_DELETE_OR_SCHEDULE_LOCKED_FILE "$INSTDIR\${ZM_SHELL_EXTENSION_NAME}.old" LEGACY') -or
    -not $nsis.Contains('FindFirst $R0 $R1 "$INSTDIR\${ZM_SHELL_EXTENSION_NAME}.old.*"') -or
    -not $nsis.Contains('!macro NSIS_HOOK_POSTUNINSTALL') -or
    -not $nsis.Contains('MoveFileExW(w "$INSTDIR", p 0, i 4) i .r0') -or
    -not $nsis.Contains('WriteRegDWORD HKCU "Software\ZManager\ShellIntegration" "PendingLoadedRequestVersion" $ZM_PreviousShellActionRequestVersion')) {
    throw "Uninstall must queue locked shell DLLs and the remaining install directory for deletion at reboot without NSIS's reboot-required flag."
}
if (-not $nsis.Contains('SHCNF_FLUSHNOWAIT (0x2000)') -or
    -not $nsis.Contains("SHChangeNotify(i 0x08000000, i 0x2000") -or
    $nsis.Contains("SHChangeNotify(i 0x08000000, i 0x1000")) {
    throw "The silent installer must not block indefinitely while notifying Explorer about association changes."
}

if (-not $nsis.Contains('Software\ZManager\ShellIntegration\ApprovedEntries') -or
    -not $nsis.Contains('ReadRegDWORD $R4 HKCU "Software\ZManager\ShellIntegration\ApprovedEntries" "${CLSID}"')) {
    throw "The installer must preserve pre-existing machine-wide Approved values it did not create."
}

# The developer loop verifies the result of that install.
$refreshScript = Join-Path $repoRoot "scripts\refresh-windows-shell-extension.ps1"
if (-not (Test-Path $refreshScript)) {
    throw "scripts\refresh-windows-shell-extension.ps1 is missing."
}
$refresh = Get-Content -Raw $refreshScript
if (-not $refresh.Contains('*.zmanager-uninstall-pending')) {
    throw "The developer refresh check must include DLL paths renamed by uninstall."
}
foreach ($guarantee in @(
    @{ Pattern = 'QueryInterface'; Message = "must QueryInterface the registered class for the classic interfaces" },
    @{ Pattern = '000214E8-0000-0000-C000-000000000046'; Message = "must check IShellExtInit" },
    @{ Pattern = '000214E4-0000-0000-C000-000000000046'; Message = "must check IContextMenu" },
    @{ Pattern = 'SessionId -eq $currentSession'; Message = "must only restart Explorer in the current session" }
)) {
    if (-not $refresh.Contains($guarantee.Pattern)) {
        throw "refresh-windows-shell-extension.ps1 $($guarantee.Message)."
    }
}
# Timestamps are not a valid staleness signal: NSIS and Copy-Item both preserve
# the source mtime, so an installed DLL carries its build time.
if ($refresh -match 'StartTime\s+-lt\s+\$installedWrite') {
    throw "Explorer staleness must not be inferred from timestamps; use the locked '.old' image instead."
}
if (-not $static.Contains('refresh-windows-shell-extension.ps1')) {
    throw "build-windows-static.ps1 must verify the installed shell extension after -Install."
}
if (-not $static.Contains('refresh-windows-shell-extension.ps1') -or -not $static.Contains('-SkipRestart')) {
    throw "The build verification must not interrupt the developer's Explorer session."
}

if (-not $handler.Contains('#[implement(IExplorerCommand, IContextMenu, IShellExtInit)]')) {
    throw "The shell extension must expose the classic IShellExtInit + IContextMenu handler."
}
if ($handler.Contains('classic_command_first')) {
    throw "InvokeCommand must use the command offset Explorer passes, which is already relative to idCmdFirst."
}
if (-not $nsis.Contains('ZM_REGISTER_GENERATED_BACKGROUND_SUBCOMMANDS SUBCOMMANDS_KEY')) {
    throw "Folder-background verbs must retain their single-target command registration."
}

# scripts\build.bat and scripts\build-windows-static.ps1 must register the
# context menu the same way: by running the NSIS installer that carries the hook.
if (-not $batch.Contains('scripts\build-windows-static.ps1')) {
    throw "scripts\build.bat must delegate to build-windows-static.ps1 so it installs through the NSIS hook."
}
if ($batch -notmatch 'build-windows-static\.ps1.*-Install') {
    throw "scripts\build.bat must pass -Install so the built installer performs the context menu registration."
}
if (-not $static.Contains('build-windows-shell-extension.ps1')) {
    throw "build-windows-static.ps1 must build the shell extension before packaging the installer."
}
if (-not $static.Contains('Install-NsisBuild')) {
    throw "build-windows-static.ps1 must install through the built NSIS package, not by copying files."
}
if (-not $static.Contains('Assert-ZManagerExecutableIsNotRunning') -or
    -not $static.Contains('Wait-ZManagerInstaller') -or
    -not $static.Contains('Installer still running...') -or
    -not $static.Contains('InstallerTimeoutSeconds')) {
    throw "The Windows build installer must reject a running target and provide bounded, visible install progress."
}

if (-not $portableIntegration.Contains('RegistrySnapshot::capture()') -or
    -not $portableIntegration.Contains('snapshot.restore()') -or
    -not $portableIntegration.Contains('finish_metadata(&source, &target, save_source_as_fallback)') -or
    -not $portableIntegration.Contains('dword_value(OWNER_KEY, "PendingLoadedRequestVersion")')) {
    throw "Portable ownership changes must snapshot and restore registry values on failure, including DWORD protocol state."
}
if (-not $portableIntegration.Contains('GetShellWindow()') -or
    -not $portableIntegration.Contains('GetWindowThreadProcessId(shell_window, &mut process_id)') -or
    -not $portableIntegration.Contains('IsWow64Process2(process, &mut process_machine, &mut native_machine)') -or
    $portableIntegration.Contains('GetNativeSystemInfo')) {
    throw "Portable DLL compatibility must use the shell process architecture, including translated-process architecture."
}

$portablePackageTest = Join-Path $PSScriptRoot "test-windows-portable-package.ps1"
if (-not (Test-Path -LiteralPath $portablePackageTest -PathType Leaf)) {
    throw "Windows portable package test is missing."
}
& $portablePackageTest

if (-not (Test-Path $extensionArtifact)) {
    throw "Windows shell extension artifact is missing: $extensionArtifact"
}

Write-Host "Windows shell integration contract is consistent."
