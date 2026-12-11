import { invoke, type Channel } from "@tauri-apps/api/core";

import type {
  AccountHostedAuthLaunchDto,
  AccountHostedAuthAudience,
  AccountBeginHostedAuthRequest,
  AccountContactCardPreviewDto,
  AccountGenerateSigningIdentityRequest,
  AccountImportSigningIdentityRequest,
  AccountInstallSigningCertificateRequest,
  AccountSnapshotDto,
  AccountLifecycleResultDto,
  AccountContactSyncResultDto,
  ArchiveChildrenPageDto,
  ArchiveChildrenRequest,
  ArchiveIndexSessionRequest,
  ArchiveIndexSnapshotDto,
  ArchiveIndexStartResponseDto,
  ArchiveSearchRequest,
  CancelJobRequest,
  CancelJobResponseDto,
  CommandErrorDto,
  CreatePlanResponse,
  DefaultHandlerSnapshotDto,
  DesktopJobSnapshotDto,
  AcceptedJobAckRequest,
  AcceptedJobEnvelopeDto,
  AcceptedJobOrigin,
  DiagnosticEventRequest,
  DiagnosticLogInfoDto,
  DiagnosticLogTailDto,
  DismissJobRequest,
  HealthcheckResponse,
  HandoffCoordinatorLeaseRequest,
  JobControlResponseDto,
  JobCatalogEnvelopeDto,
  JobSnapshotEnvelopeDto,
  NativeFileDragRequest,
  NativeFileDragAcceptanceResponse,
  NativeFileDragResponse,
  StartNativeFileDragRequest,
  PauseJobRequest,
  PlanCreateRequest,
  PreviewEntryRequest,
  CleanupNestedArchiveRootRequest,
  OpenPreviewPathRequest,
  OpenJobOutputRequest,
  PreviewEntryResponse,
  ProjectContract,
  QuickActionRequestDto,
  QuickActionStartupStateDto,
  ResumeJobRequest,
  StartCreateRequest,
  StartArchiveIndexRequest,
  StartExtractRequest,
  StartJobResponseDto,
  SystemFileIconRequest,
  SystemFileIconResponse,
  TestArchiveRequest,
  ValidateDirectoryRequest,
  ValidateDirectoryResponse,
  VerifyTzapCertificateRequest,
  VerifyTzapCertificateResponse,
  ValidateTzapSigningIdentityRequest,
  AccountCurrentUserDto,
  AccountCompleteHostedAuthRequest,
  AccountRenewCertificateRequest,
  ValidateTzapSigningIdentityResponse,
  DetectArchiveFormatRequest,
  DetectArchiveFormatResponse,
  LocalSendDeviceInfoDto,
  LocalSendDiscoverRequest,
  LocalSendRespondToTransferRequest,
  LocalSendStartReceiverRequest,
  EnqueueShareRequest,
  EnqueueShareResponse,
  ShareRecordSnapshot,
  ShareRegistrySnapshot,
  ShellIntegrationSettingsTarget,
  ShellIntegrationSetup,
  WindowsShellIntegrationStatus,
} from "./types";

export async function fetchAccountSnapshot(): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_snapshot");
}

export async function beginAccountHostedAuth(
  environment: string = "prod",
  audience: AccountHostedAuthAudience = "sign.tzap.org",
): Promise<AccountHostedAuthLaunchDto> {
  const request: AccountBeginHostedAuthRequest = { environment, audience };
  return invoke<AccountHostedAuthLaunchDto>("account_begin_hosted_auth", { request });
}

export async function applyAccountHostedCallback(request: {
  state: string;
  result: "completed" | "cancelled" | "failed";
  errorCode?: string | null;
}): Promise<void> {
  return invoke<void>("account_apply_hosted_callback", { request });
}

export async function forgetAccount(): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_forget");
}

export async function completeAccountHostedAuth(request: AccountCompleteHostedAuthRequest): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_complete_hosted_auth", { request });
}

export async function fetchAccountCurrentUser(): Promise<AccountCurrentUserDto> {
  return invoke<AccountCurrentUserDto>("account_fetch_current_user");
}

export async function generateAccountRecipientKey(label?: string): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_generate_recipient_key", {
    request: { label },
  });
}

export async function generateAccountSigningIdentity(
  request: AccountGenerateSigningIdentityRequest,
): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_generate_signing_identity", {
    request,
  });
}

export async function importAccountSigningIdentity(
  request: AccountImportSigningIdentityRequest,
): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_import_signing_identity", { request });
}

export async function installAccountSigningCertificate(
  request: AccountInstallSigningCertificateRequest,
): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_install_signing_certificate", { request });
}

export async function removeAccountRecipientKey(id: string): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_remove_recipient_key", { request: { id } });
}

export async function removeAccountSigningIdentity(id: string): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_remove_signing_identity", { request: { id } });
}

export async function setDefaultAccountSigningIdentity(id: string): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_set_default_signing_identity", { request: { id } });
}

export async function removeAccountContact(id: string): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_remove_contact", { request: { id } });
}

export async function inspectAccountContactCard(
  contactCard: Record<string, unknown>,
): Promise<AccountContactCardPreviewDto> {
  return invoke<AccountContactCardPreviewDto>("account_inspect_contact_card", {
    request: { contactCard },
  });
}

export async function acceptAccountContactCard(
  contactCard: Record<string, unknown>,
): Promise<AccountSnapshotDto> {
  return invoke<AccountSnapshotDto>("account_accept_contact_card", {
    request: { contactCard },
  });
}

export async function syncAccountContacts(): Promise<AccountContactSyncResultDto> {
  return invoke<AccountContactSyncResultDto>("account_sync_contacts");
}

export async function enrollAccountCertificate(): Promise<AccountLifecycleResultDto> {
  return invoke<AccountLifecycleResultDto>("account_enroll_certificate");
}

export async function renewAccountCertificate(certificateId: string): Promise<AccountLifecycleResultDto> {
  const request: AccountRenewCertificateRequest = { certificateId };
  return invoke<AccountLifecycleResultDto>("account_renew_certificate", { request });
}

export async function fetchHealthcheck(): Promise<HealthcheckResponse> {
  return invoke<HealthcheckResponse>("healthcheck");
}

export async function fetchProjectContract(): Promise<ProjectContract> {
  return invoke<ProjectContract>("project_contract");
}

export async function fetchSystemFileIcons(
  request: SystemFileIconRequest,
): Promise<SystemFileIconResponse> {
  return invoke<SystemFileIconResponse>("system_file_icons", {
    request,
  });
}

export async function fetchDefaultHandlerStatus(): Promise<DefaultHandlerSnapshotDto> {
  return invoke<DefaultHandlerSnapshotDto>("default_handler_status");
}

export async function setDefaultHandlers(): Promise<DefaultHandlerSnapshotDto> {
  return invoke<DefaultHandlerSnapshotDto>("default_handler_set");
}

export async function restoreDefaultHandlers(): Promise<DefaultHandlerSnapshotDto> {
  return invoke<DefaultHandlerSnapshotDto>("default_handler_restore");
}

export async function validateDirectory(
  request: ValidateDirectoryRequest,
): Promise<ValidateDirectoryResponse> {
  return invoke<ValidateDirectoryResponse>("validate_directory", {
    request,
  });
}

export async function recordDiagnosticEvent(request: DiagnosticEventRequest): Promise<void> {
  return invoke<void>("record_diagnostic_event", { request });
}

export async function fetchDiagnosticLogInfo(): Promise<DiagnosticLogInfoDto> {
  return invoke<DiagnosticLogInfoDto>("diagnostic_log_info");
}

export async function fetchDiagnosticLogTail(): Promise<DiagnosticLogTailDto> {
  return invoke<DiagnosticLogTailDto>("diagnostic_log_tail");
}

export async function fetchQuickActionStartupState(): Promise<QuickActionStartupStateDto> {
  return invoke<QuickActionStartupStateDto>("quick_action_startup_state");
}

export async function nativeFrontendReady(windowLabel: string): Promise<number> {
  return invoke<number>("native_frontend_ready", { windowLabel });
}

export async function acknowledgeNativeEvent(
  windowLabel: string,
  eventId: string,
): Promise<void> {
  return invoke<void>("acknowledge_native_event", { windowLabel, eventId });
}

export async function startArchiveIndex(
  request: StartArchiveIndexRequest,
): Promise<ArchiveIndexStartResponseDto> {
  return invoke<ArchiveIndexStartResponseDto>("start_archive_index", { request });
}

export async function waitArchiveIndex(
  request: ArchiveIndexSessionRequest,
): Promise<ArchiveIndexSnapshotDto> {
  return invoke<ArchiveIndexSnapshotDto>("wait_archive_index", { request });
}

export async function getArchiveChildren(
  request: ArchiveChildrenRequest,
): Promise<ArchiveChildrenPageDto> {
  return invoke<ArchiveChildrenPageDto>("get_archive_children", { request });
}

export async function searchArchiveIndex(
  request: ArchiveSearchRequest,
): Promise<ArchiveChildrenPageDto> {
  return invoke<ArchiveChildrenPageDto>("search_archive_index", { request });
}

export async function closeArchiveIndex(request: ArchiveIndexSessionRequest): Promise<void> {
  return invoke<void>("close_archive_index", { request });
}

export async function detectArchiveFormat(
  request: DetectArchiveFormatRequest,
): Promise<DetectArchiveFormatResponse> {
  return invoke<DetectArchiveFormatResponse>("detect_archive_format", { request });
}

export async function runPlanCreate(request: PlanCreateRequest): Promise<CreatePlanResponse> {
  return invoke<CreatePlanResponse>("plan_create", {
    request,
  });
}

export async function runStartCreate(request: StartCreateRequest): Promise<StartJobResponseDto> {
  return invoke<StartJobResponseDto>("start_create", {
    request,
  });
}

export async function runStartExtract(request: StartExtractRequest, origin?: AcceptedJobOrigin): Promise<StartJobResponseDto> {
  return invoke<StartJobResponseDto>("start_extract", {
    request,
    ...(origin ? { origin } : {}),
  });
}

export async function verifyTzapCertificate(
  request: VerifyTzapCertificateRequest,
): Promise<VerifyTzapCertificateResponse> {
  return invoke<VerifyTzapCertificateResponse>("verify_tzap_certificate", { request });
}

export async function validateTzapSigningIdentity(
  request: ValidateTzapSigningIdentityRequest,
): Promise<ValidateTzapSigningIdentityResponse> {
  return invoke<ValidateTzapSigningIdentityResponse>("validate_tzap_signing_identity", { request });
}

export async function runPreviewEntry(request: PreviewEntryRequest): Promise<PreviewEntryResponse> {
  return invoke<PreviewEntryResponse>("preview_entry", {
    request,
  });
}

export async function runMaterializeNestedArchiveEntry(request: PreviewEntryRequest): Promise<PreviewEntryResponse> {
  return runPreviewEntry({ ...request, retainForNavigation: true });
}

export async function runCleanupNestedArchiveRoot(request: CleanupNestedArchiveRootRequest): Promise<void> {
  return invoke<void>("cleanup_preview_roots", { request });
}

export async function runOpenPreviewPath(request: OpenPreviewPathRequest): Promise<void> {
  return invoke<void>("open_preview_path", { request });
}

export async function runOpenJobOutput(request: OpenJobOutputRequest): Promise<void> {
  return invoke<void>("open_job_output", { request });
}

export async function runStartNativeFileDrag(
  request: StartNativeFileDragRequest,
): Promise<NativeFileDragResponse> {
  return invoke<NativeFileDragResponse>("start_native_file_drag", {
    request,
  });
}

export async function runAcceptNativeFileDrag(
  request: NativeFileDragRequest,
): Promise<NativeFileDragAcceptanceResponse> {
  return invoke<NativeFileDragAcceptanceResponse>("accept_native_file_drag", { request });
}

export async function cleanupPreviewRoots(): Promise<void> {
  return invoke<void>("cleanup_preview_roots");
}

export function inspectTzapRecovery(archivePath: string): Promise<import("./types").TzapRecoveryInspection> {
  return invoke("inspect_tzap_recovery", { archivePath });
}

export function startTzapRecovery(request: import("./types").TzapRecoveryRequest): Promise<StartJobResponseDto> {
  return invoke("start_tzap_recovery", { request });
}

export async function runTestArchive(request: TestArchiveRequest): Promise<StartJobResponseDto> {
  return invoke<StartJobResponseDto>("test_archive", {
    request,
  });
}

export function subscribeJob(request: { jobId: string }, onSnapshot: Channel<JobSnapshotEnvelopeDto>): Promise<string> {
  return invoke<string>("subscribe_job", { request, onSnapshot });
}
export function getJobSnapshot(request: { jobId: string }): Promise<DesktopJobSnapshotDto> {
  return invoke<DesktopJobSnapshotDto>("get_job_snapshot", { request });
}
export function subscribeJobCatalog(onSnapshot: Channel<JobCatalogEnvelopeDto>): Promise<string> {
  return invoke<string>("subscribe_job_catalog", { onSnapshot });
}

export function subscribeAcceptedJobs(
  lastAcceptanceRevision: string,
  onAcceptedJob: Channel<AcceptedJobEnvelopeDto>,
): Promise<string> {
  return invoke<string>("subscribe_accepted_jobs", {
    request: { lastAcceptanceRevision },
    onAcceptedJob,
  });
}

export function acknowledgeAcceptedJob(request: AcceptedJobAckRequest): Promise<void> {
  return invoke<void>("acknowledge_accepted_job", { request });
}

export function registerHandoffCoordinator(): Promise<string> {
  return invoke<string>("register_handoff_coordinator");
}

export function revokeHandoffCoordinator(request: HandoffCoordinatorLeaseRequest): Promise<void> {
  return invoke<void>("revoke_handoff_coordinator", { request });
}
export function ackSubscription(request: { subscriptionId: string; revision: string }): Promise<void> {
  return invoke<void>("ack_subscription", { request });
}
export function unsubscribeJob(request: { subscriptionId: string }): Promise<void> {
  return invoke<void>("unsubscribe_job", { request });
}

export async function cancelJob(request: CancelJobRequest): Promise<CancelJobResponseDto> {
  return invoke<CancelJobResponseDto>("cancel_job", {
    request,
  });
}

export async function pauseJob(request: PauseJobRequest): Promise<JobControlResponseDto> {
  return invoke<JobControlResponseDto>("pause_job", {
    request,
  });
}

export async function resumeJob(request: ResumeJobRequest): Promise<JobControlResponseDto> {
  return invoke<JobControlResponseDto>("resume_job", {
    request,
  });
}

export async function dismissJob(request: DismissJobRequest): Promise<void> {
  return invoke<void>("dismiss_job", {
    request,
  });
}

export async function runLocalSendDiscover(request: LocalSendDiscoverRequest): Promise<LocalSendDeviceInfoDto[]> {
  return invoke<LocalSendDeviceInfoDto[]>("localsend_discover", { request });
}

export async function enqueueShare(request: EnqueueShareRequest): Promise<EnqueueShareResponse> {
  return invoke<EnqueueShareResponse>("enqueue_share", { request });
}

export async function setShareReceiver(request: { shareId: string; receiver: LocalSendDeviceInfoDto }): Promise<ShareRecordSnapshot> {
  return invoke<ShareRecordSnapshot>("set_share_receiver", { request });
}

export async function startShare(request: { shareId: string; acknowledgeDeliveryUncertainty?: boolean }): Promise<ShareRecordSnapshot> {
  return invoke<ShareRecordSnapshot>("start_share", { request });
}

export async function getShareQueue(): Promise<ShareRegistrySnapshot> {
  return invoke<ShareRegistrySnapshot>("get_share_queue");
}

export async function skipShare(request: { shareId: string }): Promise<ShareRecordSnapshot> {
  return invoke<ShareRecordSnapshot>("skip_share", { request });
}

export async function cancelShare(request: { shareId: string }): Promise<ShareRecordSnapshot> {
  return invoke<ShareRecordSnapshot>("cancel_share", { request });
}

export async function removeShare(request: { shareId: string }): Promise<void> {
  return invoke<void>("remove_share", { request });
}

export async function runLocalSendRespondToTransfer(request: LocalSendRespondToTransferRequest): Promise<void> {
  return invoke<void>("localsend_respond_to_transfer", { request });
}

export async function runLocalSendStartReceiver(request: LocalSendStartReceiverRequest): Promise<void> {
  return invoke<void>("localsend_start_receiver", { request });
}

export async function runLocalSendStopReceiver(): Promise<void> {
  return invoke<void>("localsend_stop_receiver");
}

export function asCommandError(value: unknown): CommandErrorDto | null {
  if (typeof value !== "object" || value === null) {
    return null;
  }

  const candidate = value as Partial<CommandErrorDto>;
  if (typeof candidate.code !== "string" || typeof candidate.message !== "string") {
    return null;
  }

  return {
    code: candidate.code,
    message: candidate.message,
    hint: candidate.hint,
    severity: candidate.severity ?? "error",
    retryable: Boolean(candidate.retryable),
  };
}

export async function fetchShellIntegrationSetup(): Promise<ShellIntegrationSetup> {
  return invoke<ShellIntegrationSetup>("shell_integration_setup");
}

export async function openShellIntegrationSettings(target: ShellIntegrationSettingsTarget): Promise<void> {
  return invoke<void>("open_shell_integration_settings", { target });
}

export async function fetchWindowsShellIntegrationStatus(): Promise<WindowsShellIntegrationStatus> {
  return invoke<WindowsShellIntegrationStatus>("windows_shell_integration_status");
}

export async function macosFinderIntegration(
  action: import("./types").FinderIntegrationAction,
): Promise<import("./types").FinderIntegrationStatus> {
  return invoke("macos_finder_integration", { action });
}

export async function enableWindowsShellIntegration(takeOver: boolean): Promise<WindowsShellIntegrationStatus> {
  return invoke<WindowsShellIntegrationStatus>("enable_windows_shell_integration", { takeOver });
}

export async function disableWindowsShellIntegration(restorePrevious: boolean): Promise<WindowsShellIntegrationStatus> {
  return invoke<WindowsShellIntegrationStatus>("disable_windows_shell_integration", { restorePrevious });
}
