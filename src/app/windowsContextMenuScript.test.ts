import { describe, expect, it } from "vitest";
import { SUPPORTED_ARCHIVE_DIALOG_EXTENSIONS } from "./archiveFileTypes";

declare const process: {
  cwd(): string;
};

declare function require(id: "fs"): {
  readFileSync(path: string, encoding: string): string;
};

declare function require(id: "path"): {
  join(...parts: string[]): string;
};

const { readFileSync } = require("fs");
const { join } = require("path");

const script = readFileSync(
  join(process.cwd(), "packaging", "windows", "nsis-context-menu.nsh"),
  "utf8",
);

const expectedWindowsArchiveExtensions = [...new Set([...SUPPORTED_ARCHIVE_DIALOG_EXTENSIONS])]
  .map((extension) => `.${extension}`)
  .sort();

function registeredArchiveExtensions(macroName: string): string[] {
  const macroStart = script.indexOf(`!macro ${macroName}`);
  expect(macroStart, `${macroName} should exist`).toBeGreaterThan(-1);
  const macroEnd = script.indexOf("!macroend", macroStart);
  expect(macroEnd, `${macroName} should end`).toBeGreaterThan(macroStart);
  return Array.from(
    script.slice(macroStart, macroEnd).matchAll(/ZM_(?:UN)?REGISTER_ARCHIVE_EXTENSION "([^"]+)"/g),
    (match) => match[1],
  ).sort();
}

describe("Windows context menu installer hook", () => {
  it("preserves shared registration when another or unknown ZManager copy owns it", () => {
    const ownerInspectionStart = script.indexOf(
      "!macro ZM_INSPECT_SHELL_REGISTRATION_OWNER",
    );
    const ownerInspectionEnd = script.indexOf("!macroend", ownerInspectionStart);
    const ownerInspection = script.slice(ownerInspectionStart, ownerInspectionEnd);
    expect(ownerInspection).toContain(
      'ReadRegStr $ZM_ShellRegistrationOwnerPath HKCU "Software\\Classes\\CLSID\\${ZM_CREATE_ROOT_CLSID}\\InprocServer32" ""',
    );
    expect(ownerInspection).toContain(
      'ReadRegStr $R2 HKCU "Software\\Classes\\CLSID\\${ZM_ARCHIVE_ROOT_CLSID}\\InprocServer32" ""',
    );
    expect(ownerInspection).toContain(
      'ReadRegStr $R3 HKCU "Software\\Classes\\*\\shellex\\ContextMenuHandlers\\${ZM_CLASSIC_CONTEXT_MENU_KEY}" ""',
    );
    expect(ownerInspection).toContain(
      'ReadRegStr $R6 HKCU "Software\\Classes\\Directory\\Background\\shell\\${ZM_MENU_KEY}" "ExtendedSubCommandsKey"',
    );
    expect(ownerInspection).toContain("GetFullPathName $R0");
    expect(ownerInspection).toContain("GetFullPathName $R1");
    expect(ownerInspection).toContain('StrCpy $ZM_ShellRegistrationEnabled "0"');
    expect(ownerInspection).toContain('StrCpy $ZM_ShellRegistrationEnabled "1"');

    const postInstallStart = script.indexOf("!macro NSIS_HOOK_POSTINSTALL");
    const postInstall = script.slice(postInstallStart, script.indexOf("!macroend", postInstallStart));
    expect(postInstall).toContain("!insertmacro ZM_ACQUIRE_SHELL_INTEGRATION_MUTEX INSTALL");
    expect(postInstall).toContain('StrCmp $ZM_ShellRegistrationEnabled "1" zm_postinstall_take_shell_owner');
    expect(postInstall).toContain("IfSilent zm_postinstall_preserve_shell_owner");
    expect(postInstall).toContain("MessageBox MB_YESNO|MB_ICONQUESTION");
    expect(postInstall).toContain('"PreviousOwnerDll"');
    expect(postInstall).toContain('"PreviousOwnerRequestVersion"');
    expect(postInstall).toContain("!insertmacro ZM_REGISTER_SHARED_SHELL_ENTRIES");
    expect(postInstall).toContain("Another ZManager copy owns Explorer integration; its registration was preserved.");
    expect(postInstall).toContain("!insertmacro ZM_RECORD_SHELL_REGISTRATION_OWNER \"installer\"");

    const preUninstallStart = script.indexOf("!macro NSIS_HOOK_PREUNINSTALL");
    const preUninstall = script.slice(preUninstallStart, script.indexOf("!macroend", preUninstallStart));
    expect(preUninstall).toContain("!insertmacro ZM_ACQUIRE_SHELL_INTEGRATION_MUTEX UNINSTALL");
    expect(preUninstall).toContain('StrCmp $ZM_ShellRegistrationEnabled "1" 0 zm_uninstall_preserve_shared_shell_owner');
    expect(preUninstall).toContain("!insertmacro ZM_REGISTER_SHARED_SHELL_ENTRIES");
    expect(preUninstall).toContain("zm_uninstall_keep_restored_owner_metadata");
    expect(preUninstall).toContain('!insertmacro ZM_DELETE_OR_SCHEDULE_LOCKED_FILE "$INSTDIR\\${ZM_SHELL_EXTENSION_NAME}" CURRENT');
    expect(preUninstall).toContain("Another ZManager copy owns Explorer integration; its registration was preserved.");

    const registrationStart = script.indexOf("!macro ZM_REGISTER_COM_CLASS");
    const registration = script.slice(registrationStart, script.indexOf("!macroend", registrationStart));
    expect(registration).toContain('ReadRegStr $R4 HKLM "${ZM_APPROVED_SHELL_EXTENSIONS_KEY}" "${CLSID}"');
    expect(registration).toContain("${If} $R4 == \"\"");
    const unregistrationStart = script.indexOf("!macro ZM_UNREGISTER_COM_CLASS");
    const unregistration = script.slice(unregistrationStart, script.indexOf("!macroend", unregistrationStart));
    expect(unregistration).toContain('ReadRegDWORD $R4 HKCU "Software\\ZManager\\ShellIntegration\\ApprovedEntries" "${CLSID}"');

    expect(script).toContain('StrCmp $ZM_ShellRegistrationEnabled "1" 0 zm_shell_extension_skip_global_protocol_write');
    expect(script).toContain('StrCmp $ZM_ShellRegistrationEnabled "1" 0 zm_shell_cleanup_done_${SUFFIX}');
  });

  it("registers the selected-item handler using the classic 7-Zip shell-extension contract", () => {
    const handlerMacroStart = script.indexOf("!macro ZM_REGISTER_CLASSIC_CONTEXT_MENU_HANDLER");
    const handlerMacroEnd = script.indexOf("!macroend", handlerMacroStart);
    expect(handlerMacroStart).toBeGreaterThan(-1);
    expect(handlerMacroEnd).toBeGreaterThan(handlerMacroStart);
    const handlerMacro = script.slice(handlerMacroStart, handlerMacroEnd);
    expect(handlerMacro).toContain("\\shellex\\ContextMenuHandlers\\${ZM_CLASSIC_CONTEXT_MENU_KEY}");
    expect(handlerMacro).toContain('"${ZM_CREATE_ROOT_CLSID}"');
    expect(script).toContain('!insertmacro ZM_REGISTER_CLASSIC_CONTEXT_MENU_HANDLER "*"');
    expect(script).toContain('!insertmacro ZM_REGISTER_CLASSIC_CONTEXT_MENU_HANDLER "Directory"');
    expect(script).toContain('!insertmacro ZM_REGISTER_CLASSIC_CONTEXT_MENU_HANDLER "Folder"');
    // The retired ExplorerCommandHandler cascade is gone for selected items;
    // only the folder background keeps a static ExtendedSubCommandsKey menu.
    expect(script).not.toContain("ExplorerCommandHandler\" \"${ROOT_CLSID}\"");
    expect(script).not.toContain("!macro ZM_WRITE_CASCADE_MENU");
    expect(script).not.toContain("ZM_WRITE_CREATE_CASCADE_MENU");
    expect(script).not.toContain("ZM_WRITE_ARCHIVE_CASCADE_MENU");
  });

  it("registers the COM class the way 7-Zip's DllRegisterServer does", () => {
    const registerStart = script.indexOf("!macro ZM_REGISTER_COM_CLASS");
    const registerEnd = script.indexOf("!macroend", registerStart);
    expect(registerStart).toBeGreaterThan(-1);
    const registerMacro = script.slice(registerStart, registerEnd);
    expect(registerMacro).toContain(
      'WriteRegStr HKCU "Software\\Classes\\CLSID\\${CLSID}" "" "${ZM_SHELL_EXTENSION_DESCRIPTION}"',
    );
    expect(registerMacro).toContain(
      'WriteRegStr HKCU "Software\\Classes\\CLSID\\${CLSID}\\InprocServer32" "" "$INSTDIR\\${ZM_SHELL_EXTENSION_NAME}"',
    );
    expect(registerMacro).toContain('"ThreadingModel" "Apartment"');
    expect(registerMacro).toContain(
      'WriteRegStr HKLM "${ZM_APPROVED_SHELL_EXTENSIONS_KEY}" "${CLSID}" "${ZM_SHELL_EXTENSION_DESCRIPTION}"',
    );

    const unregisterStart = script.indexOf("!macro ZM_UNREGISTER_COM_CLASS");
    const unregisterEnd = script.indexOf("!macroend", unregisterStart);
    expect(unregisterStart).toBeGreaterThan(-1);
    const unregisterMacro = script.slice(unregisterStart, unregisterEnd);
    expect(unregisterMacro).toContain('DeleteRegKey HKCU "Software\\Classes\\CLSID\\${CLSID}"');
    expect(unregisterMacro).toContain('DeleteRegValue HKLM "${ZM_APPROVED_SHELL_EXTENSIONS_KEY}" "${CLSID}"');
  });

  it("replaces a locked handler and defers compatible shell refreshes", () => {
    const macroStart = script.indexOf("!macro ZM_INSTALL_SHELL_EXTENSION_BINARY");
    const macroEnd = script.indexOf("!macroend", macroStart);
    expect(macroStart).toBeGreaterThan(-1);
    const macro = script.slice(macroStart, macroEnd);
    expect(macro).toContain('Rename "$INSTDIR\\${ZM_SHELL_EXTENSION_NAME}" "$INSTDIR\\${ZM_SHELL_EXTENSION_NAME}.old.$ZM_ShellExtensionBackupCounter"');
    expect(macro).toContain('ReadRegDWORD $ZM_PreviousShellActionRequestVersion HKCU "Software\\ZManager\\ShellIntegration" "PendingLoadedRequestVersion"');
    expect(macro).toContain('ReadRegDWORD $ZM_InstalledShellActionRequestVersion HKCU "Software\\ZManager\\ShellIntegration" "InstalledRequestVersion"');
    expect(macro).toContain('StrCpy $ZM_InstalledShellActionRequestVersion "1"');
    expect(macro).toContain('File /oname=${ZM_SHELL_EXTENSION_NAME} "${ZM_SHELL_EXTENSION_SOURCE}"');
    expect(macro).not.toContain("/REBOOTOK");
    const cleanupStart = script.indexOf("!macro ZM_CLEANUP_STALE_SHELL_EXTENSION_IMAGES");
    const cleanupEnd = script.indexOf("!macroend", cleanupStart);
    const cleanup = script.slice(cleanupStart, cleanupEnd);
    expect(cleanup).toContain('FindFirst $R0 $R1 "$INSTDIR\\${ZM_SHELL_EXTENSION_NAME}.old.*"');
    expect(cleanup).toContain('Delete "$INSTDIR\\$R1"');
    expect(cleanup).toContain("FindNext $R0 $R1");
    // A silent install must fail loudly instead of registering a handler that
    // points at a DLL that never got written.
    expect(macro).toContain("Abort ");

    const postInstallStart = script.indexOf("!macro NSIS_HOOK_POSTINSTALL");
    const postInstall = script.slice(postInstallStart, script.indexOf("!macroend", postInstallStart));
    expect(postInstall).toContain("!insertmacro ZM_INSTALL_SHELL_EXTENSION_BINARY");
    expect(postInstall).toContain("!insertmacro ZM_RESTART_EXPLORER_IF_INCOMPATIBLE");
    expect(script).toContain('WriteRegDWORD HKCU "Software\\ZManager\\ShellIntegration" "InstalledRequestVersion" ${ZM_SHELL_ACTION_REQUEST_VERSION}');
    expect(script).toContain('WriteRegDWORD HKCU "Software\\ZManager\\ShellIntegration" "PendingLoadedRequestVersion" $ZM_PreviousShellActionRequestVersion');
    expect(postInstall).not.toContain('File /oname=${ZM_SHELL_EXTENSION_NAME}');

    const restartStart = script.indexOf("!macro ZM_RESTART_EXPLORER_IF_INCOMPATIBLE");
    const restartEnd = script.indexOf("!macroend", restartStart);
    const restart = script.slice(restartStart, restartEnd);
    expect(restart).toContain("${ZM_MIN_SUPPORTED_SHELL_ACTION_REQUEST_VERSION}");
    expect(restart).toContain("${ZM_SHELL_ACTION_REQUEST_VERSION}");
    expect(restart).toContain("zm_shell_handler_protocol_compatible");
    expect(restart).toContain("IfSilent zm_explorer_restart_now");
    expect(restart).toContain("MessageBox MB_YESNO");
  });

  it("keeps the archive submenu actions in the requested order", () => {
    const generatedSource = readFileSync(
      join(process.cwd(), "native", "windows-shell-extension", "src", "generated.rs"),
      "utf8",
    );

    expect(generatedSource).toContain("pub(crate) const ARCHIVE_ROOT_CLSID");
    expect(generatedSource).toContain("pub(crate) const CREATE_ROOT_CLSID");
    const archiveActionsStart = generatedSource.indexOf("pub(crate) const ARCHIVE_EXPLORER_ACTIONS");
    const createActionsStart = generatedSource.indexOf("pub(crate) const CREATE_EXPLORER_ACTIONS");
    expect(archiveActionsStart).toBeGreaterThan(-1);
    expect(createActionsStart).toBeGreaterThan(archiveActionsStart);
    const archiveActions = generatedSource.slice(archiveActionsStart, createActionsStart);

    let cursor = -1;
    for (const action of [
      "ExtractHere",
      "ExtractToFolder",
      "Open",
      "Compress",
      "CompressTzap",
      "CompressZip",
      "CompressSevenZ",
      "CompressTarZst",
      "CompressTarGz",
    ]) {
      const marker = `ExplorerAction::${action}`;
      const index = archiveActions.indexOf(marker);
      expect(index, `${marker} should be present`).toBeGreaterThan(-1);
      expect(index, `${marker} should follow the previous action`).toBeGreaterThan(cursor);
      cursor = index;
    }

    const generatedScript = readFileSync(
      join(process.cwd(), "packaging", "windows", "nsis-shell-actions.generated.nsh"),
      "utf8",
    );
    expect(generatedScript).toContain('!define ZM_ARCHIVE_ROOT_CLSID "{D5BA8F7A-BB17-4C40-BB7B-28E971B37288}"');
    expect(generatedScript).toContain('!define ZM_CREATE_ROOT_CLSID "{5AF01874-4485-4FCF-B31A-37918614B6C5}"');
    expect(generatedScript).toContain("!macro ZM_REGISTER_GENERATED_SHELL_EXTENSION_CLASSES");
    expect(generatedScript).not.toContain("ZM_REGISTER_GENERATED_ARCHIVE_SUBCOMMANDS");
    expect(generatedScript).not.toContain("ZM_REGISTER_GENERATED_CREATE_FILE_SUBCOMMANDS");
    expect(generatedScript).toContain("!macro ZM_REGISTER_GENERATED_BACKGROUND_SUBCOMMANDS SUBCOMMANDS_KEY");
  });

  it("does not use the removed shell multi-select coordinator flag", () => {
    expect(script).not.toContain("--shell-multi-select");
  });

  it("cleans up the retired generic file cascade without writing it again", () => {
    expect(script).toContain('!insertmacro ZM_DELETE_CASCADE_MENU "Software\\Classes\\*\\shell"');
    expect(script).not.toContain('!insertmacro ZM_WRITE_FILTERED_CREATE_CASCADE_MENU "Software\\Classes\\*\\shell"');
  });

  it("does not include macOS-only AddToAar action", () => {
    const generatedScript = readFileSync(
      join(process.cwd(), "packaging", "windows", "nsis-shell-actions.generated.nsh"),
      "utf8",
    );
    expect(generatedScript).not.toContain("AddToAar");
    expect(generatedScript).not.toContain("compressAppleArchive");
    expect(generatedScript).not.toContain("compress-aar");
  });

  it("keeps Windows archive extension registration aligned with frontend archive support", () => {
    expect(registeredArchiveExtensions("ZM_REGISTER_ARCHIVE_EXTENSIONS")).toEqual(
      expectedWindowsArchiveExtensions,
    );
    expect(registeredArchiveExtensions("ZM_UNREGISTER_ARCHIVE_EXTENSIONS")).toEqual(
      expectedWindowsArchiveExtensions,
    );
    for (const extension of expectedWindowsArchiveExtensions) {
      expect(script).toContain(`NOT System.FileExtension:=${extension}`);
    }
  });
});
