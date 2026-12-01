export type WindowsShellIntegrationStatus = Readonly<{
  state:
    | "unsupported"
    | "disabled"
    | "enabledThisCopy"
    | "enabledOtherCopy"
    | "staleRegistration"
    | "inconsistentRegistration"
    | "unknownOwner"
    | "incompatibleArchitecture"
    | "inspectionFailed";
  currentExecutable: string;
  currentDll: string;
  registeredExecutable: string | null;
  registeredDll: string | null;
  ownerKind: string | null;
  previousOwnerExecutable: string | null;
  explorerRefreshMayBePending: boolean;
  detail: string | null;
}>;
