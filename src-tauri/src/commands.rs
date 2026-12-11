use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use openssl::asn1::Asn1Time;
use openssl::hash::MessageDigest;
use openssl::pkcs12::Pkcs12;
use openssl::x509::X509;
use tauri::{AppHandle, Manager, State, WebviewWindow, ipc::Channel};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};
use tauri_plugin_opener::OpenerExt;

use crate::archive_selection::{ArchivePathSet, archive_entry_key};
#[cfg(test)]
use crate::dto::ArchiveListingResponse;
#[cfg(test)]
use crate::job_dto::TestJobEventsSnapshot;
use crate::{
    archive_index::ArchiveIndexRegistry,
    constants, destination_reservation,
    dto::{
        AckSubscriptionRequest, AcknowledgeAcceptedJobRequest, ArchiveEntryDto, ArchiveEntryKindDto, CleanupNestedArchiveRootRequest, CreatePlanEntryDto,
        CreatePlanResponse, DestinationCollisionStrategyDto, HandoffCoordinatorLeaseRequest, NativeFileDragAcceptanceResponse, NativeFileDragOutcomeDto,
        NativeFileDragRequest, NativeFileDragResponse, OpenJobOutputRequest, OpenPreviewPathRequest, PauseJobRequest, PlanCreateRequest, PreviewEntryRequest,
        PreviewEntryResponse, ProjectContract, ProjectIntegrationContract, ResumeJobRequest, StartCreateRequest, StartExtractRequest,
        StartNativeFileDragRequest, SubscribeAcceptedJobsRequest, SubscribeJobRequest, SubscriptionRequest, SystemFileIconRequest, SystemFileIconResponse,
        TestArchiveRequest, TzapRestorePolicyDto, ValidateDirectoryRequest, ValidateDirectoryResponse,
    },
    error::{CommandErrorDto, ErrorSeverityDto},
    job_dto::{
        AcceptedJobEnvelopeDto, DesktopJobSnapshotDto, JobActionKindDto, JobArtifactKindDto, JobAvailableActionDto, JobCatalogEnvelopeDto,
        JobControlResponseDto, JobEventDto, JobEventKindDto, JobKindDto, JobOutputArtifactDto, JobPhaseDto, JobRetryDescriptorDto, JobSnapshotEnvelopeDto,
        JobTerminalSummaryDto, StartJobResponseDto,
    },
    job_registry::{JobEventCollector, JobRegistry, forward_latest_values},
    native_launch_inbox::NativeLaunchInbox,
    quick_action::QuickActionLaunchCoordinator,
};
use zmanager_core::archive_browser::{self, BrowserExtractOptions, BrowserListOptions};
use zmanager_core::engine::tzap::{
    TzapArchiveSignatureCheck, TzapArchiveStatusCheck, TzapArchiveTimeCheck, TzapArchiveTrustCheck, TzapArchiveVerification, TzapArchiveVerificationOutcome,
};
use zmanager_core::engine::{
    AppleArchiveCreateOptions, CreateOptions, EntryId, SelectedExtractOptions, SevenZCreateOptions, TarGzCreateOptions, TarZstdCreateOptions,
    TzapCreateOptions, TzapKeySource, TzapRestoreOptions, TzapRestorePolicy, ZipCompression, ZipCreateOptions, is_tzap_archive_path,
};
use zmanager_core::jobs::{CancellationToken, JobEvent, JobEventSink};
use zmanager_core::manifest::{ManifestFileType, PlanError, PlanOptions, plan_archives};
use zmanager_core::safety::{ExtractionPolicy, OverwritePolicy, UnsafeFilePolicy};
use zmanager_core::secrets::SecretString;
use zmanager_tzap_hosted::auth_client::SIGN_TZAP_BASE_URL;
use zmanager_tzap_hosted::status_client::{TzapArchiveStatusTarget, TzapStatusClient, TzapStatusResponse, compose_tzap_archive_verification_with_status};

#[tauri::command]
pub fn healthcheck() -> crate::dto::HealthcheckResponse {
    let report = zmanager_core::healthcheck();
    crate::dto::HealthcheckResponse {
        engine: report.engine,
        version: report.version,
        ready: report.ready,
        summary: report.summary(),
        shell: constants::DESKTOP_SHELL_NAME,
        status: if report.ready { "ready" } else { "not-ready" },
        app_version: env!("CARGO_PKG_VERSION"),
        build_id: option_env!("ZMANAGER_BUILD_ID").unwrap_or("dev"),
    }
}

#[tauri::command]
pub fn project_contract() -> crate::dto::ProjectContract {
    use crate::dto::SourceTableCapabilitiesDto;

    let package_kind = crate::native_integration::current_package_kind();
    let capabilities = crate::native_integration::capability_snapshots(std::env::consts::OS, package_kind, &crate::platform::capability_observations());

    // Build the Compress source-table capability set for the running platform.
    // Follows the expected platform outcomes table in the implementation plan.
    // Safe base (always available): name, kind, size, modified, sourcePath
    let mut available_column_ids = vec!["name", "kind", "size", "modified", "sourcePath"];

    // All platforms: created, accessed, linkTarget (core planner captures these)
    available_column_ids.push("created");
    available_column_ids.push("accessed");
    available_column_ids.push("linkTarget");

    available_column_ids.extend_from_slice(crate::platform::source_table_column_ids());

    ProjectContract {
        commands: constants::PLANNED_COMMANDS,
        platform_strategy: constants::PLATFORM_STRATEGY,
        core_dependency: constants::CORE_DEPENDENCY,
        platform_integration: ProjectIntegrationContract { platform: std::env::consts::OS, package_kind, capabilities },
        source_table_capabilities: SourceTableCapabilitiesDto { available_column_ids },
        local_send_available: true,
    }
}

// Deliberately NOT `#[tauri::command(async)]`. The macOS implementation ends in
// `DispatchQueue.main.sync` (NativeHostOperations.swift), because NSWorkspace
// icon lookup and NSImage drawing are AppKit main-thread work. Running the
// command on a worker therefore does not move that work off the main thread; it
// just adds a blocking cross-thread hop and stalls the worker behind whatever
// the main thread is doing. Keep it on the IPC thread, which is already main.
#[tauri::command]
pub fn system_file_icons(request: SystemFileIconRequest) -> SystemFileIconResponse {
    SystemFileIconResponse { icons: crate::platform::system_file_icons(&request.entries) }
}

// Runs off the main thread: filesystem metadata and read_dir.
#[tauri::command(async)]
pub fn validate_directory(request: ValidateDirectoryRequest) -> ValidateDirectoryResponse {
    let path = request.path.trim();
    if path.is_empty() {
        return ValidateDirectoryResponse { exists: false, is_directory: false, accessible: false };
    }

    match std::fs::metadata(path) {
        Ok(metadata) => {
            let is_directory = metadata.is_dir();
            let accessible = is_directory && std::fs::read_dir(path).is_ok();
            ValidateDirectoryResponse { exists: true, is_directory, accessible }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => ValidateDirectoryResponse { exists: false, is_directory: false, accessible: false },
        Err(_) => ValidateDirectoryResponse { exists: true, is_directory: false, accessible: false },
    }
}

#[tauri::command]
pub fn quick_action_startup_state(state: State<'_, QuickActionLaunchCoordinator>) -> crate::dto::QuickActionStartupStateDto {
    state.startup_state().to_dto()
}

#[tauri::command]
pub fn native_frontend_ready(window_label: String, state: State<'_, NativeLaunchInbox>) -> Result<usize, CommandErrorDto> {
    state.frontend_ready(&window_label).map_err(|error| CommandErrorDto::invalid_request(format!("native inbox readiness failed: {error:?}")))
}

#[tauri::command]
pub fn acknowledge_native_event(window_label: String, event_id: String, state: State<'_, NativeLaunchInbox>) -> Result<(), CommandErrorDto> {
    state.acknowledge(&window_label, &event_id).map_err(|error| CommandErrorDto::invalid_request(format!("native event acknowledgement failed: {error:?}")))
}

#[cfg(test)]
fn quick_action_startup_state_internal(state: &crate::quick_action::QuickActionStartupState) -> crate::dto::QuickActionStartupStateDto {
    state.to_dto()
}

#[cfg(test)]
pub fn list_archive(request: crate::dto::ListArchiveRequest) -> Result<ArchiveListingResponse, CommandErrorDto> {
    let archive_path = ensure_non_empty_path(request.archive_path, "archivePath")?;

    let listing = archive_browser::list_entries_with_options(
        Path::new(&archive_path),
        BrowserListOptions { password: request.password.as_deref(), ..Default::default() },
    )
    .map_err(crate::platform::map_archive_browser_error)?;

    let mut total_size = 0u64;
    let mut has_size = false;
    let mut entries = Vec::with_capacity(listing.entries.len());
    let entry_count = listing.entries.len();

    for entry in listing.entries {
        if let Some(size) = entry.size {
            total_size = total_size.saturating_add(size);
            has_size = true;
        }

        entries.push(ArchiveEntryDto {
            path: entry.path,
            kind: map_browser_entry_kind(entry.kind),
            size: entry.size,
            compressed_size: entry.compressed_size,
            modified: entry.modified,
            mode: entry.mode,
            metadata_diagnostics: entry.metadata_diagnostics,
            encrypted: entry.encrypted,
            method: entry.method,
            crc: entry.crc.map(|c| format!("{:08X}", c)),
            comment: entry.comment,
            created: entry.created,
            accessed: entry.accessed,
            solid: entry.solid,
            link_target: entry.link_target,
            attributes: entry.attributes,
            uid: entry.uid,
            gid: entry.gid,
            owner: entry.owner,
            group: entry.group,
        });
    }

    Ok(ArchiveListingResponse { archive_path, entries, entry_count, total_size: if has_size { Some(total_size) } else { None } })
}

#[tauri::command]
pub fn start_archive_index(
    request: crate::dto::StartArchiveIndexRequest,
    registry: State<'_, ArchiveIndexRegistry>,
) -> Result<crate::dto::ArchiveIndexStartResponseDto, CommandErrorDto> {
    registry.start(request)
}

#[tauri::command]
pub async fn wait_archive_index(
    request: crate::dto::ArchiveIndexSessionRequest,
    registry: State<'_, ArchiveIndexRegistry>,
) -> Result<crate::dto::ArchiveIndexSnapshotDto, CommandErrorDto> {
    registry.inner().clone().wait_for_change(&request.session_id, request.after_revision.as_deref()).await
}

#[tauri::command]
pub async fn get_archive_children(
    request: crate::dto::ArchiveChildrenRequest,
    registry: State<'_, ArchiveIndexRegistry>,
) -> Result<crate::dto::ArchiveChildrenPageDto, CommandErrorDto> {
    registry.children(request).await
}

#[tauri::command]
pub async fn search_archive_index(
    request: crate::dto::ArchiveSearchRequest,
    registry: State<'_, ArchiveIndexRegistry>,
) -> Result<crate::dto::ArchiveChildrenPageDto, CommandErrorDto> {
    registry.inner().clone().search(request).await
}

#[tauri::command]
pub fn close_archive_index(request: crate::dto::ArchiveIndexSessionRequest, registry: State<'_, ArchiveIndexRegistry>) -> Result<(), CommandErrorDto> {
    registry.close(&request.session_id)
}

// Runs off the main thread: recursive filesystem walk with per-entry stat.
#[tauri::command(async)]
pub fn plan_create(request: PlanCreateRequest) -> Result<CreatePlanResponse, CommandErrorDto> {
    let sources = normalize_non_empty_paths(&request.sources)?;

    let mut options = if request.clean_source { PlanOptions::clean_source() } else { PlanOptions::default() };
    options.respect_gitignore = request.respect_gitignore;
    options.exclude_names = request.exclude_names.unwrap_or_default();
    options.exclude_archive_paths = request.exclude_archive_paths.unwrap_or_default();
    options.include_archive_paths = request.include_archive_paths.unwrap_or_default();
    options.follow_symlinks = request.follow_symlinks;

    let manifest = plan_archives(sources, &options).map_err(map_plan_error)?;
    let included_count = manifest.included_count();
    let excluded_count = manifest.excluded_count();
    let mut identity_cache = crate::platform::IdentityCache::new();
    let plan_entries: Vec<CreatePlanEntryDto> = manifest.entries.iter().map(|entry| create_plan_entry_to_dto(entry, &mut identity_cache)).collect();
    let entries = manifest.entries.iter().map(|entry| entry.archive_path.clone()).collect();
    let excluded_entries = manifest.excluded_entries.into_iter().map(|entry| entry.archive_path).collect();
    let warnings = manifest.warnings.into_iter().map(|warning| warning.message).collect();

    Ok(CreatePlanResponse {
        included_count,
        excluded_count,
        total_bytes: manifest.total_bytes,
        excluded_bytes: manifest.excluded_bytes,
        entries,
        plan_entries,
        excluded_entries,
        warnings,
    })
}

fn create_plan_entry_to_dto(entry: &zmanager_core::manifest::ManifestEntry, cache: &mut crate::platform::IdentityCache) -> CreatePlanEntryDto {
    let link_target = entry.symlink_target.as_ref().map(|p| p.to_string_lossy().to_string());

    // Collect platform metadata from the source path.
    // Do not follow symlinks: table metadata describes the archived object.
    let source_meta = std::fs::symlink_metadata(&entry.source_path).ok();

    let created = source_meta.as_ref().and_then(|m| m.created().ok()).and_then(system_time_to_epoch_seconds_string);

    let accessed = source_meta.as_ref().and_then(|m| m.accessed().ok()).and_then(system_time_to_epoch_seconds_string);

    let platform_metadata = crate::platform::source_platform_metadata(&entry.source_path, source_meta.as_ref(), &entry.permissions, cache);

    CreatePlanEntryDto {
        path: entry.archive_path.clone(),
        kind: map_manifest_file_type(entry.file_type),
        size: matches!(entry.file_type, ManifestFileType::File).then_some(entry.size),
        modified: entry.modified.and_then(system_time_to_epoch_seconds_string),
        mode: entry.permissions.unix_mode,
        source_path: entry.source_path.to_string_lossy().to_string(),
        created,
        accessed,
        attributes: platform_metadata.attributes,
        link_target,
        uid: platform_metadata.uid,
        gid: platform_metadata.gid,
        owner: platform_metadata.owner,
        group: platform_metadata.group,
    }
}

fn map_manifest_file_type(file_type: ManifestFileType) -> ArchiveEntryKindDto {
    match file_type {
        ManifestFileType::File => ArchiveEntryKindDto::File,
        ManifestFileType::Directory => ArchiveEntryKindDto::Directory,
        ManifestFileType::Symlink => ArchiveEntryKindDto::Symlink,
        ManifestFileType::Other => ArchiveEntryKindDto::Special,
    }
}

fn system_time_to_epoch_seconds_string(time: SystemTime) -> Option<String> {
    time.duration_since(UNIX_EPOCH).ok().map(|duration| duration.as_secs().to_string())
}

#[tauri::command]
pub fn start_create(
    request: StartCreateRequest,
    app: AppHandle,
    account_runtime: State<'_, crate::account::AccountRuntime>,
    registry: State<'_, JobRegistry>,
    diagnostics: State<'_, crate::diagnostics::DiagnosticLog>,
) -> Result<StartJobResponseDto, CommandErrorDto> {
    start_create_service(request, &app, account_runtime.inner(), &registry, Some(diagnostics.inner().clone()))
}

pub(crate) fn start_create_service(
    request: StartCreateRequest,
    app: &AppHandle,
    account_runtime: &crate::account::AccountRuntime,
    registry: &JobRegistry,
    diagnostics: Option<crate::diagnostics::DiagnosticLog>,
) -> Result<StartJobResponseDto, CommandErrorDto> {
    let is_tzap = request.format == crate::dto::ArchiveFormatDto::Tzap;
    let has_signing_selection = request.tzap_certificates.as_ref().and_then(|options| options.signing_selection.as_ref()).is_some();
    let signing_selection_kind = request
        .tzap_certificates
        .as_ref()
        .and_then(|options| options.signing_selection.as_ref())
        .map(|selection| match selection {
            crate::dto::TzapSigningSelectionDto::None => "explicitNone",
            crate::dto::TzapSigningSelectionDto::EnrolledIdentity { .. } => "enrolledIdentity",
            crate::dto::TzapSigningSelectionDto::OneTimePkcs12 { .. } => "oneTimePkcs12",
            crate::dto::TzapSigningSelectionDto::OneTimeCertificateAndKey { .. } => "oneTimeCertificateAndKey",
        })
        .unwrap_or("notProvided");
    if let Some(diagnostics) = diagnostics.as_ref() {
        let _ = diagnostics.record(
            "create",
            "requested",
            crate::diagnostics::fields([
                ("format", serde_json::json!(format!("{:?}", request.format))),
                ("sourceCount", serde_json::json!(request.sources.len())),
                ("hasSigningSelection", serde_json::json!(has_signing_selection)),
                ("signingSelectionKind", serde_json::json!(signing_selection_kind)),
            ]),
        );
    }
    let app_for_worker = app.clone();
    let runtime_for_worker = account_runtime.clone();
    let diagnostics_for_worker = diagnostics.clone();
    let tzap_options = request.tzap_certificates.clone();
    let response = start_create_internal_with_resolver(request, registry, diagnostics.clone(), move || {
        if !is_tzap {
            return Ok(None);
        }
        if let Some(diagnostics) = diagnostics_for_worker.as_ref() {
            let _ = diagnostics.record("create", "signingResolutionStarted", crate::diagnostics::fields([]));
        }
        let result = crate::account::resolve_tzap_create_inputs(&app_for_worker, &runtime_for_worker, tzap_options.as_ref()).map(Some);
        if let Some(diagnostics) = diagnostics_for_worker.as_ref() {
            let _ = diagnostics.record(
                "create",
                if result.is_ok() { "signingResolutionCompleted" } else { "signingResolutionFailed" },
                crate::diagnostics::fields([]),
            );
        }
        result
    })?;
    if let Some(diagnostics) = diagnostics.as_ref() {
        let _ = diagnostics.record(
            "create",
            "jobAccepted",
            crate::diagnostics::fields([
                ("jobKind", serde_json::json!(format!("{:?}", response.kind))),
                ("status", serde_json::json!(format!("{:?}", response.status))),
            ]),
        );
    }
    Ok(response)
}

fn read_recipient_public_key_der(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("unable to read recipient certificate: {error}"))?;
    let certificate = X509::from_pem(&bytes).or_else(|_| X509::from_der(&bytes)).map_err(|error| format!("recipient certificate is invalid: {error}"))?;
    certificate.public_key().and_then(|key| key.public_key_to_der()).map_err(|error| format!("recipient certificate public key is invalid: {error}"))
}

#[cfg(test)]
pub(crate) fn start_create_internal(request: StartCreateRequest, registry: &JobRegistry) -> Result<StartJobResponseDto, CommandErrorDto> {
    start_create_internal_with_resolver(request, registry, None, || Ok(None))
}

fn start_create_internal_with_resolver(
    request: StartCreateRequest,
    registry: &JobRegistry,
    diagnostics: Option<crate::diagnostics::DiagnosticLog>,
    resolve_tzap: impl FnOnce() -> Result<Option<crate::account::ResolvedTzapCreateInputs>, CommandErrorDto> + Send + 'static,
) -> Result<StartJobResponseDto, CommandErrorDto> {
    let sources = normalize_non_empty_paths(&request.sources)?;
    let destination_path = ensure_non_empty_path(request.destination_path, "destinationPath")?;
    let replace_destination = request.replace_existing && request.destination_collision_strategy != DestinationCollisionStrategyDto::Rename;

    if destination_path.ends_with('/') || destination_path.ends_with('\\') {
        return Err(CommandErrorDto::invalid_request("destinationPath must include a file name, not just a directory"));
    }

    if let Ok(metadata) = std::fs::metadata(&destination_path) {
        if replace_destination && metadata.is_dir() {
            return Err(CommandErrorDto::invalid_request(format!("destinationPath must be a file path, not a directory: {destination_path}")));
        }
    } else {
        let parent = Path::new(&destination_path).parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or(Path::new("."));
        if !parent.exists() {
            return Err(CommandErrorDto::not_found(
                format!("destination directory does not exist: {destination_path}"),
                Some("Choose a destination inside an existing directory.".to_string()),
            ));
        }
    }

    validate_source_paths_exist(&sources)?;

    let mut plan_options = if request.clean_source { PlanOptions::clean_source() } else { PlanOptions::default() };
    plan_options.exclude_names = request.exclude_names.unwrap_or_default();
    plan_options.exclude_archive_paths = request.exclude_archive_paths.unwrap_or_default();
    plan_options.include_archive_paths = request.include_archive_paths.unwrap_or_default();
    plan_options.respect_gitignore = request.respect_gitignore;
    plan_options.follow_symlinks = request.follow_symlinks;
    let plan_options_for_thread = plan_options;

    let kind = match request.format {
        crate::dto::ArchiveFormatDto::Zip => JobKindDto::ZipCreate,
        crate::dto::ArchiveFormatDto::TarZst => JobKindDto::TarZstdCreate,
        crate::dto::ArchiveFormatDto::TarGz => JobKindDto::TarGzCreate,
        crate::dto::ArchiveFormatDto::Tzap => JobKindDto::TzapCreate,
        crate::dto::ArchiveFormatDto::SevenZ => JobKindDto::SevenZCreate,
        crate::dto::ArchiveFormatDto::AppleArchive => JobKindDto::AppleArchiveCreate,
    };

    let password = request.password.filter(|value| !value.is_empty());
    if request.volume_count.is_some_and(|value| value < 2) {
        return Err(CommandErrorDto::invalid_request("volumeCount must be at least 2 or omitted"));
    }
    let requested_volume_size = request.volume_size.filter(|value| *value > 0);
    let requested_volume_count = request.volume_count.filter(|value| *value > 1);
    if let Some(certificates) = request.tzap_certificates.as_ref() {
        let has_recipient_selection = certificates.recipient_selection.as_ref().is_some_and(|selection| {
            !selection.recipient_key_ids.is_empty() || !selection.contact_recipient_ids.is_empty() || !selection.one_time_certificate_paths.is_empty()
        });
        if has_recipient_selection && password.is_some() {
            return Err(CommandErrorDto::invalid_request("TZAP recipient encryption cannot be combined with a password"));
        }
        if has_recipient_selection
            && (requested_volume_size.is_some() || requested_volume_count.is_some() || request.tzap_volume_loss_tolerance.unwrap_or(0) > 0)
        {
            return Err(CommandErrorDto::invalid_request("TZAP recipient encryption cannot be split or use volume-loss tolerance"));
        }
        if let Some(crate::dto::TzapSigningSelectionDto::OneTimeCertificateAndKey { certificate_path, private_key_path, .. }) =
            certificates.signing_selection.as_ref()
            && (certificate_path.is_empty() || private_key_path.is_empty())
        {
            return Err(CommandErrorDto::invalid_request("TZAP signing requires both a certificate and a matching private key"));
        }
    }
    if request.format != crate::dto::ArchiveFormatDto::Tzap && requested_volume_count.is_some() {
        return Err(CommandErrorDto::invalid_request("volumeCount is supported only for TZAP archives"));
    }
    if request.format != crate::dto::ArchiveFormatDto::Tzap && request.tzap_volume_loss_tolerance.unwrap_or(0) > 0 {
        return Err(CommandErrorDto::invalid_request("volume-loss tolerance is supported only for TZAP archives"));
    }
    if requested_volume_size.is_some() && requested_volume_count.is_some() {
        return Err(CommandErrorDto::invalid_request("volumeSize and volumeCount are mutually exclusive"));
    }
    if request.tzap_volume_loss_tolerance.unwrap_or(0) > 0 && requested_volume_size.is_none() && requested_volume_count.is_none() {
        return Err(CommandErrorDto::invalid_request("volume-loss tolerance requires an active split mode"));
    }
    if let Some(count) = requested_volume_count
        && u32::from(request.tzap_volume_loss_tolerance.unwrap_or(0)) >= count
    {
        return Err(CommandErrorDto::invalid_request("volume-loss tolerance must be less than volumeCount"));
    }

    let reservation = if replace_destination {
        destination_reservation::try_reserve(PathBuf::from(&destination_path))
    } else {
        destination_file_candidates(&destination_path)
            .filter_map(destination_reservation::try_reserve)
            .find(|reservation| destination_path_is_available(reservation.path()))
    }
    .ok_or_else(|| CommandErrorDto::new("destination_busy", "No destination file name is available", None::<String>, ErrorSeverityDto::Warning, true))?;
    let destination_path = reservation.path().to_string_lossy().into_owned();

    let (accepted_job, token) = registry.try_accept_job(kind, crate::job_dto::AcceptedJobOriginDto::MainWindow).map_err(subscription_error)?;
    let response = accepted_job.job.clone();
    registry
        .configure_recovery_facts(
            &response.job_id,
            None,
            vec![JobOutputArtifactDto { artifact_id: "output".into(), kind: JobArtifactKindDto::Archive, path: destination_path.clone() }],
            vec![JobAvailableActionDto { action_id: "reveal-output".into(), kind: JobActionKindDto::Reveal, artifact_id: "output".into() }],
        )
        .map_err(subscription_error)?;
    registry.emit_direct_event(
        &response.job_id,
        JobEventDto {
            event_type: JobEventKindDto::Started,
            job_kind: Some(kind),
            phase: None,
            code: None,
            hint: None,
            severity: None,
            retryable: None,
            path: None,
            bytes: None,
            total_bytes: None,
            total_bytes_processed: Some(0),
            entries: Some(0),
            total_entries: None,
            message: Some("Starting archive creation.".to_string()),
        },
    );
    let registry_for_thread = registry.clone();
    let job_id = response.job_id.clone();

    let replace_existing = request.replace_existing;
    let preserve_metadata = request.preserve_metadata;
    let compression_level = request.compression_level;
    let volume_size = requested_volume_size;
    let volume_count = requested_volume_count;
    let tzap_recovery_percentage = request.tzap_recovery_percentage.unwrap_or(5).min(100);
    let tzap_volume_loss_tolerance = if volume_size.is_some() || volume_count.is_some() { request.tzap_volume_loss_tolerance.unwrap_or(0).min(16) } else { 0 };
    let zip_compression = request.zip_compression;
    let seven_z_solid = request.seven_z_solid.unwrap_or(true);
    let seven_z_threads = request.seven_z_threads.filter(|value| *value > 0);
    let seven_z_chunk_size = request.seven_z_chunk_size.filter(|value| *value > 0);
    let seven_z_encrypt_file_names = request.seven_z_encrypt_file_names.unwrap_or(true);
    let tzap_bootstrap_sidecar = request.tzap_bootstrap_sidecar.unwrap_or(false);
    let format = request.format;

    let request_sources = sources;
    let destination = destination_path;
    let kind_for_thread = kind;
    let plan_options = plan_options_for_thread;
    let diagnostics_for_worker_lifecycle = diagnostics.clone();
    thread::spawn(move || {
        let _destination_reservation = reservation;
        let worker_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(diagnostics) = diagnostics_for_worker_lifecycle.as_ref() {
                let _ = diagnostics.record(
                    "create",
                    "workerStarted",
                    crate::diagnostics::fields([
                        ("jobId", serde_json::json!(job_id)),
                        ("workerThreadId", serde_json::json!(crate::diagnostics::current_thread_id())),
                    ]),
                );
            }
            let mut sink = JobEventCollector::new(&registry_for_thread, job_id.clone()).with_diagnostics(diagnostics_for_worker_lifecycle.clone());
            let mut resolved_tzap = match resolve_tzap() {
                Ok(resolved) => resolved,
                Err(error) => {
                    record_job_diagnostic_outcome(
                        diagnostics_for_worker_lifecycle.as_ref(),
                        &registry_for_thread,
                        &job_id,
                        "create",
                        kind_for_thread,
                        Err(&error),
                    );
                    registry_for_thread.emit_direct_event(&job_id, JobEventDto::failed_from_command_error(kind_for_thread, error));
                    return;
                }
            };
            if let Some(diagnostics) = diagnostics_for_worker_lifecycle.as_ref() {
                let _ = diagnostics.record("create", "workerInputsResolved", crate::diagnostics::fields([]));
            }
            if let Some(resolved) = resolved_tzap.as_mut() {
                let mut public_keys = resolved.recipient_public_keys.take().unwrap_or_default();
                for path in resolved.one_time_recipient_certificate_paths.take().unwrap_or_default() {
                    match read_recipient_public_key_der(&path) {
                        Ok(public_key) => public_keys.push(public_key),
                        Err(error) => {
                            let command_error =
                                CommandErrorDto::new("account_recipient_certificate_invalid", error, None::<String>, ErrorSeverityDto::Error, false);
                            record_job_diagnostic_outcome(
                                diagnostics_for_worker_lifecycle.as_ref(),
                                &registry_for_thread,
                                &job_id,
                                "create",
                                kind_for_thread,
                                Err(&command_error),
                            );
                            registry_for_thread.emit_direct_event(&job_id, JobEventDto::failed_from_command_error(kind_for_thread, command_error));
                            return;
                        }
                    }
                }
                resolved.recipient_public_keys = Some(public_keys);
                resolved.one_time_recipient_certificate_paths = Some(Vec::new());
            }
            let create_options = match format {
                crate::dto::ArchiveFormatDto::Zip => CreateOptions::Zip(ZipCreateOptions {
                    compression: match zip_compression {
                        Some(crate::dto::ZipCompressionDto::Store) => ZipCompression::Store,
                        _ => ZipCompression::Deflate,
                    },
                    level: compression_level.map(i64::from),
                    preserve_metadata,
                    replace_existing,
                    password: password.as_deref().map(SecretString::from),
                    volume_size,
                }),
                crate::dto::ArchiveFormatDto::TarZst => {
                    let level = compression_level.and_then(|value| i32::try_from(value).ok()).unwrap_or(TarZstdCreateOptions::default().level);
                    CreateOptions::TarZstd(TarZstdCreateOptions { level, preserve_metadata, replace_existing, ..TarZstdCreateOptions::default() })
                }
                crate::dto::ArchiveFormatDto::TarGz => {
                    let level = compression_level.and_then(|value| i32::try_from(value).ok()).unwrap_or(TarGzCreateOptions::default().level);
                    CreateOptions::TarGz(TarGzCreateOptions { level, preserve_metadata, replace_existing })
                }
                crate::dto::ArchiveFormatDto::Tzap => {
                    let resolved = resolved_tzap;
                    let (key_source, resolved_signing, signing_selection_provided) = if let Some(resolved) = resolved {
                        let public_keys = resolved.recipient_public_keys.unwrap_or_default();
                        let key_source = if resolved.recipient_selection_provided {
                            if public_keys.is_empty() { TzapKeySource::NoPassword } else { TzapKeySource::RecipientPublicKeys(public_keys) }
                        } else {
                            password.as_deref().map(SecretString::from).map_or(TzapKeySource::NoPassword, TzapKeySource::Passphrase)
                        };
                        (key_source, resolved.signing, resolved.signing_selection_provided)
                    } else {
                        let key_source = password.as_deref().map(SecretString::from).map_or(TzapKeySource::NoPassword, TzapKeySource::Passphrase);
                        (key_source, None, false)
                    };
                    let x509_signing = if signing_selection_provided { resolved_signing } else { None };
                    CreateOptions::Tzap(TzapCreateOptions {
                        key_source,
                        level: compression_level.and_then(|value| i32::try_from(value).ok()).unwrap_or(3),
                        preserve_metadata,
                        replace_existing,
                        volume_size,
                        volume_count,
                        recovery_percentage: tzap_recovery_percentage,
                        volume_loss_tolerance: tzap_volume_loss_tolerance,
                        x509_signing,
                        emit_bootstrap_sidecar: tzap_bootstrap_sidecar,
                    })
                }
                crate::dto::ArchiveFormatDto::SevenZ => CreateOptions::SevenZ(SevenZCreateOptions {
                    solid: seven_z_solid,
                    level: compression_level,
                    preserve_metadata,
                    password: password.as_deref().map(SecretString::from),
                    encrypt_file_names: seven_z_encrypt_file_names,
                    replace_existing,
                    volume_size,
                    threads: seven_z_threads,
                    chunk_size: seven_z_chunk_size,
                }),
                crate::dto::ArchiveFormatDto::AppleArchive => CreateOptions::AppleArchive(AppleArchiveCreateOptions {
                    preserve_metadata,
                    replace_existing,
                    password: password.clone(),
                    ..Default::default()
                }),
            };

            if let Some(diagnostics) = diagnostics_for_worker_lifecycle.as_ref() {
                let _ = diagnostics.record("create", "engineStarted", crate::diagnostics::fields([]));
            }
            let progress_heartbeat = diagnostics_for_worker_lifecycle.as_ref().filter(|diagnostics| diagnostics.verbose_enabled()).map(|diagnostics| {
                let diagnostics = diagnostics.clone();
                let registry = registry_for_thread.clone();
                let job_id = job_id.clone();
                let worker_thread_id = crate::diagnostics::current_thread_id();
                crate::diagnostics::DiagnosticHeartbeat::start(Duration::from_secs(5), move || {
                    let Some(snapshot) = registry.current_job_snapshot(&job_id) else {
                        return;
                    };
                    let progress = &snapshot.progress_facts;
                    let mut fields = crate::diagnostics::fields([
                        ("jobId", serde_json::json!(job_id)),
                        ("workerThreadId", serde_json::json!(worker_thread_id)),
                        ("heartbeatThreadId", serde_json::json!(crate::diagnostics::current_thread_id())),
                        ("revision", serde_json::json!(snapshot.revision)),
                        ("status", serde_json::json!(snapshot.status)),
                        ("activePhase", serde_json::json!(progress.active_phase)),
                        ("processedBytes", serde_json::json!(progress.processed_bytes)),
                        ("totalBytes", serde_json::json!(progress.total_bytes)),
                        ("phaseProcessedBytes", serde_json::json!(progress.phase_processed_bytes)),
                        ("phaseTotalBytes", serde_json::json!(progress.phase_total_bytes)),
                        ("processedEntries", serde_json::json!(progress.processed_entries)),
                        ("totalEntries", serde_json::json!(progress.total_entries)),
                        ("preparationBytesCatalogued", serde_json::json!(progress.preparation_bytes_catalogued)),
                        ("preparationBytesTotal", serde_json::json!(progress.preparation_bytes_total)),
                        ("preparationEntriesProcessed", serde_json::json!(progress.preparation_entries_processed)),
                        ("preparationEntriesTotal", serde_json::json!(progress.preparation_entries_total)),
                        ("activeElapsedMillis", serde_json::json!(progress.active_elapsed_millis)),
                    ]);
                    if let Some(entry) = progress.current_path.as_deref().and_then(safe_archive_entry_for_diagnostics) {
                        fields.insert("currentEntry".to_owned(), serde_json::json!(entry));
                    }
                    let _ = diagnostics.record_verbose("create", "progressHeartbeat", fields);
                })
            });
            let result =
                zmanager_core::jobs::run_engine_create_job_from_sources(&request_sources, &destination, &create_options, &plan_options, &token, &mut sink)
                    .map(|report| JobTerminalSummaryDto {
                        written_entries: usize::try_from(report.written_entries).unwrap_or(usize::MAX),
                        skipped_entries: Some(usize::try_from(report.skipped_entries).unwrap_or(usize::MAX)),
                        partial: report.partial,
                        written_bytes: report.written_bytes,
                        warnings: report.warnings,
                    })
                    .map_err(|error| {
                        record_archive_error_context(diagnostics_for_worker_lifecycle.as_ref(), &job_id, "create", kind_for_thread, &error);
                        crate::platform::archive_error::map_engine_error(error)
                    });

            drop(progress_heartbeat);

            match result {
                Ok(summary) => {
                    if summary.partial || summary.skipped_entries.unwrap_or_default() > 0 || !summary.warnings.is_empty() {
                        record_job_diagnostic_outcome(
                            diagnostics_for_worker_lifecycle.as_ref(),
                            &registry_for_thread,
                            &job_id,
                            "create",
                            kind_for_thread,
                            Ok(&summary),
                        );
                    }
                    complete_job_if_needed(&registry_for_thread, &job_id, kind_for_thread, summary)
                }
                Err(error) => {
                    record_job_diagnostic_outcome(
                        diagnostics_for_worker_lifecycle.as_ref(),
                        &registry_for_thread,
                        &job_id,
                        "create",
                        kind_for_thread,
                        Err(&error),
                    );
                    registry_for_thread.emit_direct_event(&job_id, JobEventDto::failed_from_command_error(kind_for_thread, error));
                }
            }
            if let Some(diagnostics) = diagnostics_for_worker_lifecycle.as_ref() {
                let _ = diagnostics.record("create", "workerFinished", crate::diagnostics::fields([]));
            }
        }));

        if let Err(payload) = worker_result {
            let panic_message = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("archive worker panicked without a message")
                .to_owned();
            if let Some(diagnostics) = diagnostics_for_worker_lifecycle.as_ref() {
                let _ = diagnostics.record("create", "workerPanicked", crate::diagnostics::fields([("message", serde_json::json!(panic_message))]));
            }
            let error = CommandErrorDto::new(
                "archive_worker_panicked",
                format!("Archive worker terminated unexpectedly: {panic_message}"),
                None::<String>,
                ErrorSeverityDto::Error,
                false,
            );
            record_job_diagnostic_outcome(diagnostics_for_worker_lifecycle.as_ref(), &registry_for_thread, &job_id, "create", kind_for_thread, Err(&error));
            registry_for_thread.emit_direct_event(&job_id, JobEventDto::failed_from_command_error(kind_for_thread, error));
        }
    });

    Ok(response)
}

// Runs off the main thread: recipient-key resolution reads the account catalog
// and secure store before the worker is spawned.
#[tauri::command(async)]
pub fn start_extract(
    request: StartExtractRequest,
    app: AppHandle,
    account_runtime: State<'_, crate::account::AccountRuntime>,
    registry: State<'_, JobRegistry>,
    origin: Option<crate::job_dto::AcceptedJobOriginDto>,
) -> Result<StartJobResponseDto, CommandErrorDto> {
    let recipient_private_key =
        request.recipient_key_id.as_deref().map(|key_id| crate::account::resolve_tzap_recipient_private_key(&app, &account_runtime, key_id)).transpose()?;
    start_extract_internal_with_recipient_key_and_origin(
        request,
        &registry,
        recipient_private_key,
        origin.unwrap_or(crate::job_dto::AcceptedJobOriginDto::MainWindow),
        Some(app),
    )
}

// Runs off the main thread: file read plus PKCS12 key derivation.
#[tauri::command(async)]
pub fn validate_tzap_signing_identity(
    request: crate::dto::ValidateTzapSigningIdentityRequest,
) -> Result<crate::dto::ValidateTzapSigningIdentityResponse, CommandErrorDto> {
    let identity_path = ensure_non_empty_path(request.identity_path, "identityPath")?;
    let identity_bytes = std::fs::read(&identity_path).map_err(|error| map_io_error(identity_path.clone(), error))?;
    let identity = Pkcs12::from_der(&identity_bytes).map_err(map_identity_error)?;
    let parsed = identity.parse2(request.password.as_deref().unwrap_or_default()).map_err(map_identity_error)?;
    let private_key = parsed.pkey.ok_or_else(|| CommandErrorDto::invalid_request("P12/PFX bundle does not contain a private key"))?;
    let certificate = parsed.cert.ok_or_else(|| CommandErrorDto::invalid_request("P12/PFX bundle does not contain a signing certificate"))?;
    let now = Asn1Time::days_from_now(0).map_err(map_identity_error)?;
    if certificate.not_before() > now.as_ref() || certificate.not_after() < now.as_ref() {
        return Err(CommandErrorDto::invalid_request("P12/PFX signing certificate is outside its validity period"));
    }
    let certificate_key = certificate.public_key().map_err(map_identity_error)?;
    if !private_key.public_eq(&certificate_key) {
        return Err(CommandErrorDto::invalid_request("P12/PFX private key does not match its signing certificate"));
    }
    let certificate_sha256 = certificate.digest(MessageDigest::sha256()).map_err(map_identity_error)?;
    let subject =
        certificate.subject_name().entries().next().and_then(|entry| entry.data().to_string().ok()).unwrap_or_else(|| "Unnamed signing certificate".to_owned());
    let chain_certificate_count = parsed.ca.as_ref().map_or(0, |chain| chain.len());
    let warnings = if chain_certificate_count == 0 { vec!["The bundle has no intermediate certificate chain.".to_owned()] } else { Vec::new() };
    Ok(crate::dto::ValidateTzapSigningIdentityResponse {
        certificate_sha256: hex_bytes(certificate_sha256.as_ref()),
        chain_certificate_count,
        subject,
        warnings,
    })
}

fn map_identity_error(error: openssl::error::ErrorStack) -> CommandErrorDto {
    CommandErrorDto::new("certificate_error", format!("Unable to create signing identity: {error}"), None::<String>, ErrorSeverityDto::Error, false)
}

fn archive_signature_check_label(check: TzapArchiveSignatureCheck) -> &'static str {
    match check {
        TzapArchiveSignatureCheck::Ok => "ok",
        TzapArchiveSignatureCheck::Absent => "absent",
        TzapArchiveSignatureCheck::Invalid => "invalid",
        TzapArchiveSignatureCheck::UnsupportedProfile => "unsupported_profile",
        TzapArchiveSignatureCheck::VolumesIncomplete => "volumes_incomplete",
    }
}

fn archive_trust_check_label(check: TzapArchiveTrustCheck) -> &'static str {
    match check {
        TzapArchiveTrustCheck::ProductionRoot => "production_root",
        TzapArchiveTrustCheck::StagingRoot => "staging_root",
        TzapArchiveTrustCheck::Untrusted => "untrusted",
    }
}

fn archive_time_check_label(check: TzapArchiveTimeCheck) -> &'static str {
    match check {
        TzapArchiveTimeCheck::ValidAtSigning => "valid_at_signing",
        TzapArchiveTimeCheck::ExpiredSinceSigning => "expired_since_signing",
        TzapArchiveTimeCheck::ExpiredAtSigning => "expired_at_signing",
    }
}

fn archive_status_check_label(check: &TzapArchiveStatusCheck) -> (&'static str, Option<String>) {
    match check {
        TzapArchiveStatusCheck::FreshValid => ("fresh_valid", None),
        TzapArchiveStatusCheck::BeforeRevocation { revoked_at_unix_seconds, reason } => {
            ("signed_before_renewal", reason.clone().or_else(|| Some(revoked_at_unix_seconds.to_string())))
        }
        TzapArchiveStatusCheck::Revoked { reason, .. } => ("revoked", reason.clone()),
        TzapArchiveStatusCheck::Suspended => ("suspended", None),
        TzapArchiveStatusCheck::Unavailable { reason } => ("status_unavailable", reason.clone()),
    }
}

fn archive_verification_state(verification: &TzapArchiveVerification) -> &'static str {
    match (&verification.outcome, &verification.status) {
        (TzapArchiveVerificationOutcome::Verified, _) => "fresh_valid",
        (TzapArchiveVerificationOutcome::VerifiedWithCaveat, TzapArchiveStatusCheck::BeforeRevocation { .. }) => "signed_before_renewal",
        (TzapArchiveVerificationOutcome::VerifiedWithCaveat, TzapArchiveStatusCheck::Unavailable { reason: None }) => "cryptographically_intact_offline",
        (TzapArchiveVerificationOutcome::VerifiedWithCaveat, TzapArchiveStatusCheck::Unavailable { reason: Some(_) }) => "status_unavailable",
        (TzapArchiveVerificationOutcome::VerifiedWithCaveat, _) => "verified_with_caveat",
        (TzapArchiveVerificationOutcome::NotSigned, _) => "not_signed",
        (TzapArchiveVerificationOutcome::Unverifiable, _) => "unverifiable",
        (TzapArchiveVerificationOutcome::Failed, _) => "invalid",
    }
}

fn archive_verification_response(
    verification: TzapArchiveVerification,
    status_response: Option<&TzapStatusResponse>,
) -> crate::dto::VerifyTzapCertificateResponse {
    let verification_state = archive_verification_state(&verification).to_owned();
    let headline = verification.headline_label().to_owned();
    let (status_check, status_reason) = archive_status_check_label(&verification.status);
    let signer = verification.signer;
    crate::dto::VerifyTzapCertificateResponse {
        outcome: verification_state.clone(),
        subject: signer.as_ref().map_or_else(String::new, |signer| signer.subject.clone()),
        issuer: signer.as_ref().map_or_else(String::new, |signer| signer.issuer.clone()),
        serial_number_hex: signer.as_ref().map_or_else(String::new, |signer| signer.serial_number_hex.clone()),
        certificate_sha256: signer.as_ref().map_or_else(String::new, |signer| signer.certificate_sha256_hex.clone()),
        signed_at_unix_seconds: signer.as_ref().map_or(0, |signer| signer.signed_at_unix_seconds),
        trust_anchor_subject: None,
        verified_chain_subjects: Vec::new(),
        diagnostics: vec![headline],
        verification_state,
        signature_check: archive_signature_check_label(verification.signature).to_owned(),
        trust_check: archive_trust_check_label(verification.trust).to_owned(),
        certificate_time: archive_time_check_label(verification.certificate_time).to_owned(),
        status_check: status_check.to_owned(),
        status_reason,
        status_this_update_unix_seconds: status_response.and_then(|status| status.this_update_unix_seconds),
        status_next_update_unix_seconds: status_response.and_then(|status| status.next_update_unix_seconds),
        status_revoked_at_unix_seconds: status_response.and_then(|status| status.revoked_at_unix_seconds),
        status_revocation_reason: status_response.and_then(|status| status.revocation_reason.clone()),
        status_revocation_category: status_response.and_then(|status| status.revocation_category.clone()),
    }
}

fn hosted_status_base_url(environment: Option<&str>) -> Result<&'static str, CommandErrorDto> {
    let default_environment = if option_env!("ZMANAGER_TZAP_BUILD_ENV") == Some("staging") { "staging" } else { "prod" };
    let requested_environment = environment.unwrap_or(default_environment);
    crate::account::ensure_build_environment_allows(requested_environment)?;
    match requested_environment {
        "local" => Ok("http://localhost:8787"),
        "staging" => Ok(crate::constants::TZAP_SERVER_BASE_URL),
        "prod" => Ok(SIGN_TZAP_BASE_URL),
        _ => Err(CommandErrorDto::invalid_request("Unsupported hosted environment")),
    }
}

// Keep this on Tauri's synchronous command path. The verification flow is also
// used by the embedded GUI driver after a create/extract task, and moving this
// command to the async-command threadpool can leave that IPC call unresolved
// after the preceding task window has completed. The bounded HTTP client still
// limits the online status enhancement; failures degrade to an unavailable
// status rather than changing the archive verification result.
#[tauri::command]
pub fn verify_tzap_certificate(request: crate::dto::VerifyTzapCertificateRequest) -> Result<crate::dto::VerifyTzapCertificateResponse, CommandErrorDto> {
    let archive_path = ensure_non_empty_path(request.archive_path, "archivePath")?;
    if !is_tzap_archive_path(Path::new(&archive_path)) {
        return Err(CommandErrorDto::invalid_request("certificate verification is available only for TZAP archives"));
    }

    if request.check_current_status && cfg!(feature = "hosted-online") {
        let trust = zmanager_core::engine::tzap::TzapX509TrustOptions {
            trusted_ca_certificates: request.trusted_ca_certificate_paths.iter().map(PathBuf::from).collect(),
            trusted_system_roots: request.trusted_system_roots,
            // Current status is an explicit online enhancement, but it must
            // remain usable from the default offline verification surface.
            // The bundled official root is the fallback when the user has not
            // selected a custom/system trust source.
            include_official_tzap_root: request.include_official_tzap_root || !request.validate_trust,
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
        let offline = zmanager_core::engine::tzap::verify_tzap_archive_public_no_key(&archive_path, &trust, now)
            .map_err(|error| CommandErrorDto::operation_failed(error.to_string()))?;
        let mut status_response = None;
        let status_base_url = hosted_status_base_url(request.environment.as_deref())?;
        let verification = if let Some(signer) = &offline.signer {
            let transport = crate::hosted_transport::HostedHttpTransport::new().map_err(CommandErrorDto::operation_failed)?;
            let status_client = TzapStatusClient::new(status_base_url, &transport);
            match status_client.status_by_fingerprint(&signer.certificate_sha256_hex) {
                Ok(status) => {
                    let composed = TzapArchiveStatusTarget::from_leaf_certificate_der(&signer.leaf_certificate_der, None)
                        .map(|target| compose_tzap_archive_verification_with_status(offline.clone(), &target, &status, now))
                        .unwrap_or_else(|_| offline.clone());
                    status_response = Some(status);
                    composed
                }
                Err(_) => TzapArchiveVerification::new(
                    offline.signature,
                    offline.trust,
                    offline.certificate_time,
                    TzapArchiveStatusCheck::Unavailable { reason: Some("status request unavailable".to_owned()) },
                    offline.signer,
                    offline.signer_is_this_device,
                ),
            }
        } else {
            offline
        };
        return Ok(archive_verification_response(verification, status_response.as_ref()));
    }

    let trust = zmanager_core::engine::tzap::TzapX509TrustOptions {
        trusted_ca_certificates: request.trusted_ca_certificate_paths.iter().map(PathBuf::from).collect(),
        trusted_system_roots: request.trusted_system_roots,
        // The default verification action is an offline TZAP verification, so
        // it must still validate archive integrity, certificate time, chain,
        // and the embedded official roots. Custom/system trust remains an
        // explicit opt-in through the existing request fields.
        include_official_tzap_root: request.include_official_tzap_root || !request.validate_trust,
    };
    if request.validate_trust && !trust.has_trust_source() {
        return Err(CommandErrorDto::invalid_request("trust validation requires the official TZAP root, a custom CA, or system roots"));
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let offline = zmanager_core::engine::tzap::verify_tzap_archive_public_no_key(&archive_path, &trust, now)
        .map_err(|error| CommandErrorDto::operation_failed(error.to_string()))?;
    Ok(archive_verification_response(offline, None))
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(output, "{byte:02x}");
    }
    output
}

#[cfg(test)]
pub(crate) fn start_extract_internal(request: StartExtractRequest, registry: &JobRegistry) -> Result<StartJobResponseDto, CommandErrorDto> {
    start_extract_internal_with_spawner(request, registry, |worker| {
        thread::spawn(worker);
    })
}

pub(crate) fn start_extract_internal_with_recipient_key_and_origin(
    request: StartExtractRequest,
    registry: &JobRegistry,
    recipient_private_key: Option<zmanager_core::secrets::SecretBytes>,
    origin: crate::job_dto::AcceptedJobOriginDto,
    app: Option<AppHandle>,
) -> Result<StartJobResponseDto, CommandErrorDto> {
    start_extract_internal_with_origin_and_spawner(request, registry, recipient_private_key, origin, app, |worker| {
        thread::spawn(worker);
    })
}

#[cfg(test)]
fn start_extract_internal_with_spawner(
    request: StartExtractRequest,
    registry: &JobRegistry,
    spawn_worker: impl FnOnce(Box<dyn FnOnce() + Send + 'static>),
) -> Result<StartJobResponseDto, CommandErrorDto> {
    start_extract_internal_with_origin_and_spawner(request, registry, None, crate::job_dto::AcceptedJobOriginDto::MainWindow, None, spawn_worker)
}

fn start_extract_internal_with_origin_and_spawner(
    request: StartExtractRequest,
    registry: &JobRegistry,
    recipient_private_key: Option<zmanager_core::secrets::SecretBytes>,
    origin: crate::job_dto::AcceptedJobOriginDto,
    app: Option<AppHandle>,
    spawn_worker: impl FnOnce(Box<dyn FnOnce() + Send + 'static>),
) -> Result<StartJobResponseDto, CommandErrorDto> {
    let archive_path = ensure_non_empty_path(request.archive_path, "archivePath")?;
    let requested_destination_path = ensure_non_empty_path(request.destination_path, "destinationPath")?;
    let should_rename_destination = match request.destination_collision_strategy {
        DestinationCollisionStrategyDto::Refuse => false,
        DestinationCollisionStrategyDto::Rename => true,
        DestinationCollisionStrategyDto::RenameIfBlocked => {
            let path = Path::new(&requested_destination_path);
            // The engine can apply the overwrite policy to entries once it has a directory.
            path.symlink_metadata().is_ok() && !path.is_dir()
        }
    };
    let destination_reservation = if should_rename_destination {
        Some(
            destination_directory_candidates(&requested_destination_path)
                .filter_map(destination_reservation::try_reserve)
                .find(|reservation| destination_path_is_available(reservation.path()))
                .ok_or_else(|| {
                    CommandErrorDto::new("destination_busy", "No destination folder name is available", None::<String>, ErrorSeverityDto::Warning, true)
                })?,
        )
    } else {
        None
    };
    let destination_path = destination_reservation.as_ref().map_or(requested_destination_path, |reservation| reservation.path().to_string_lossy().into_owned());
    let entry_paths = normalize_optional_entry_paths(request.entry_paths)?;
    let excluded_entry_paths = normalize_entry_paths(request.excluded_entry_paths);
    if request.select_all && !entry_paths.is_empty() {
        return Err(CommandErrorDto::invalid_request("select-all extraction cannot include explicit entry paths"));
    }
    if !request.select_all && !excluded_entry_paths.is_empty() {
        return Err(CommandErrorDto::invalid_request("entry exclusions require select-all extraction"));
    }
    if recipient_private_key.is_some() && !entry_paths.is_empty() {
        return Err(CommandErrorDto::invalid_request("Recipient-key extraction currently requires a whole-archive operation"));
    }
    let password = request.password.filter(|value| !value.is_empty());
    let format_kind = zmanager_core::archive_format::detect_archive_format(&archive_path);
    if recipient_private_key.is_some() && password.is_some() {
        return Err(CommandErrorDto::invalid_request("Choose either a recipient key or an archive password for extraction"));
    }
    if recipient_private_key.is_some() && format_kind != zmanager_core::archive_format::ArchiveFormatKind::Tzap {
        return Err(CommandErrorDto::invalid_request("Recipient-key extraction is available only for TZAP archives"));
    }
    let kind = match format_kind {
        zmanager_core::archive_format::ArchiveFormatKind::Zip | zmanager_core::archive_format::ArchiveFormatKind::SplitZip => JobKindDto::ZipExtract,
        zmanager_core::archive_format::ArchiveFormatKind::TarZst => JobKindDto::TarZstdExtract,
        zmanager_core::archive_format::ArchiveFormatKind::SevenZ => JobKindDto::SevenZExtract,
        zmanager_core::archive_format::ArchiveFormatKind::Rar => JobKindDto::RarExtract,
        zmanager_core::archive_format::ArchiveFormatKind::Tzap => JobKindDto::TzapExtract,
        zmanager_core::archive_format::ArchiveFormatKind::AppleArchive => JobKindDto::AppleArchiveExtract,
        zmanager_core::archive_format::ArchiveFormatKind::RawStream => JobKindDto::RawStreamExtract,
        _ => JobKindDto::ArchiveExtract,
    };

    let (accepted_job, token) = registry.try_accept_job(kind, origin).map_err(subscription_error)?;
    let response = accepted_job.job.clone();
    registry
        .configure_recovery_facts(
            &response.job_id,
            Some(JobRetryDescriptorDto::ExtractArchive {
                action_id: "retry-with-password".into(),
                archive_path: archive_path.clone(),
                destination_path: destination_path.clone(),
                overwrite: request.overwrite,
                destination_collision_strategy: request.destination_collision_strategy,
                entry_paths: entry_paths.clone(),
                select_all: request.select_all,
                excluded_entry_paths: excluded_entry_paths.clone(),
                strip_components: request.strip_components,
                flatten_paths: request.flatten_paths,
                deduplicate_root: request.deduplicate_root,
                tzap_restore_policy: request.tzap_restore_policy,
                tzap_allow_degraded: request.tzap_allow_degraded,
                ignore_symlinks: request.ignore_symlinks,
                locale: request.locale.clone(),
            }),
            vec![JobOutputArtifactDto { artifact_id: "output".into(), kind: JobArtifactKindDto::Directory, path: destination_path.clone() }],
            vec![JobAvailableActionDto { action_id: "open-output".into(), kind: JobActionKindDto::Open, artifact_id: "output".into() }],
        )
        .map_err(subscription_error)?;
    let registry_for_thread = registry.clone();
    let job_id = response.job_id.clone();
    let app_for_thread = app;
    let diagnostics = app_for_thread.as_ref().and_then(|app| app.try_state::<crate::diagnostics::DiagnosticLog>()).map(|state| state.inner().clone());
    let overwrite = request.overwrite;
    let request_locale = request.locale.clone();
    let mut policy = extraction_policy(request.overwrite, request.strip_components, request.ignore_symlinks, &excluded_entry_paths);
    policy.flatten_paths = request.flatten_paths;
    let tzap_restore_options = TzapRestoreOptions {
        policy: map_tzap_restore_policy(request.tzap_restore_policy),
        allow_degraded: request.tzap_allow_degraded,
        allow_absolute_symlinks: false,
    };
    let recipient_private_key = recipient_private_key;

    spawn_worker(Box::new(move || {
        let _destination_reservation = destination_reservation;
        let mut sink = JobEventCollector::new(&registry_for_thread, job_id.clone());
        let result = run_extract_job(
            &archive_path,
            &destination_path,
            &entry_paths,
            &excluded_entry_paths,
            password,
            recipient_private_key,
            policy,
            request.deduplicate_root,
            tzap_restore_options,
            &token,
            &mut sink,
            kind,
            diagnostics.as_ref(),
            app_for_thread,
            request_locale,
        );

        match result {
            Ok(summary) => {
                if summary.partial || summary.skipped_entries.unwrap_or_default() > 0 || !summary.warnings.is_empty() {
                    record_job_diagnostic_outcome(diagnostics.as_ref(), &registry_for_thread, &job_id, "extract", kind, Ok(&summary));
                }
                complete_job_if_needed(&registry_for_thread, &job_id, kind, summary);
            }
            Err(error) => {
                if let Some(diagnostics) = &diagnostics {
                    record_job_diagnostic_outcome(Some(diagnostics), &registry_for_thread, &job_id, "extract", kind, Err(&error));
                    let _ = diagnostics.record(
                        "extract",
                        "jobFailurePolicy",
                        crate::diagnostics::fields([
                            ("jobKind", serde_json::json!(kind)),
                            ("overwrite", serde_json::json!(overwrite)),
                            ("destinationCollisionStrategy", serde_json::json!(request.destination_collision_strategy)),
                        ]),
                    );
                }
                registry_for_thread.emit_direct_event(&job_id, JobEventDto::failed_from_command_error(kind, error));
            }
        }
    }));

    Ok(response)
}

/// Runs one extraction to completion: the whole archive (Extract All /
/// Extract to Folder / the quick action, when `entry_paths` is empty) or a
/// specific selection (Extract Selected). Both cases open the same engine
/// handle and drive progress through the same `JobContext`-backed sink, so
/// there is exactly one place that reports extraction progress, not one per
/// caller.
struct InteractiveOverwriteResolver {
    app: AppHandle,
    job_id: String,
    mode: InteractiveOverwriteMode,
    cancellation: CancellationToken,
    locale: InteractiveOverwriteLocale,
    archive_listing: Option<Arc<zmanager_core::engine::ArchiveListing>>,
    task_window_awaited: bool,
}

/// How long the first prompt waits for the job's task window, which the
/// frontend opens only after `start_extract` returns: an early conflict would
/// otherwise show an ownerless dialog that the new task window then covers.
const TASK_WINDOW_WAIT: std::time::Duration = std::time::Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum InteractiveOverwriteMode {
    Ask,
    ReplaceAll,
    SkipAll,
    RenameAll,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum OverwritePromptDecision {
    Replace,
    ReplaceAll,
    MoreOptions,
    Skip,
    SkipAll,
    RenameAll,
    Quit,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum InteractiveOverwriteLocale {
    English,
    SimplifiedChinese,
}

impl InteractiveOverwriteLocale {
    fn from_request(locale: Option<&str>) -> Self {
        if locale.is_some_and(|value| value.eq_ignore_ascii_case("zh-CN")) { Self::SimplifiedChinese } else { Self::English }
    }
}

/// Size and modification time shown for each side of an overwrite conflict,
/// mirroring the details 7-Zip's overwrite dialog lists for both files.
#[derive(Debug, Clone, Default, Eq, PartialEq)]
struct OverwriteItemDetails {
    is_directory: bool,
    size: Option<u64>,
    modified: Option<String>,
}

impl InteractiveOverwriteResolver {
    fn new(app: AppHandle, job_id: String, cancellation: CancellationToken, locale: Option<&str>) -> Self {
        Self {
            app,
            job_id,
            mode: InteractiveOverwriteMode::Ask,
            cancellation,
            locale: InteractiveOverwriteLocale::from_request(locale),
            archive_listing: None,
            task_window_awaited: false,
        }
    }

    /// The job's visible task window, waiting for it only on the first prompt:
    /// once the user sends the job to the background the window stays gone.
    fn task_window(&mut self) -> Option<tauri::WebviewWindow> {
        let label = format!("task-{}", self.job_id);
        let visible = |app: &AppHandle| tauri::Manager::get_webview_window(app, &label).filter(|window| window.is_visible().unwrap_or(false));
        if self.task_window_awaited {
            return visible(&self.app);
        }
        self.task_window_awaited = true;
        let deadline = Instant::now() + TASK_WINDOW_WAIT;
        loop {
            let window = visible(&self.app);
            if window.is_some() || Instant::now() >= deadline || self.cancellation.is_cancelled() {
                return window;
            }
            thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    fn show_prompt(&self, title: &str, message: String, buttons: MessageDialogButtons) -> MessageDialogResult {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        self.app.dialog().message(message).title(title).kind(MessageDialogKind::Warning).buttons(buttons).show_with_result(move |result| {
            let _ = sender.send(result);
        });
        receive_dialog_result(&receiver, &self.cancellation)
    }

    fn archive_item_details(&self, archive_path: &str) -> OverwriteItemDetails {
        let key = archive_entry_key(archive_path);
        self.archive_listing
            .as_ref()
            .and_then(|listing| listing.entries.iter().find(|entry| archive_entry_key(&entry.path) == key))
            .map(|entry| OverwriteItemDetails {
                is_directory: entry.kind == zmanager_core::archive_browser::BrowserEntryKind::Directory,
                size: entry.size,
                modified: entry.modified.as_deref().and_then(parse_listing_time).and_then(crate::platform::format_local_time),
            })
            .unwrap_or_default()
    }

    fn prompt_decision(&mut self, conflict: &zmanager_core::safety::OverwriteConflict) -> OverwritePromptDecision {
        let existing = existing_item_details(&conflict.destination_path);
        let incoming = self.archive_item_details(&conflict.archive_path);
        let content = overwrite_prompt_content(self.locale, &display_path(&conflict.destination_path), &existing, &conflict.archive_path, &incoming);
        let prompt = match self.locale {
            InteractiveOverwriteLocale::English => crate::platform::OverwritePrompt {
                title: "Confirm file replacement",
                instruction: "The destination folder already contains this item.",
                content: &content,
                replace: "&Replace",
                replace_all: "Replace &all",
                skip: "&Skip",
                skip_all: "Skip a&ll",
                rename_all: "Re&name all",
                cancel: "Cancel",
            },
            InteractiveOverwriteLocale::SimplifiedChinese => crate::platform::OverwritePrompt {
                title: "确认替换文件",
                instruction: "目标文件夹已包含此项目。",
                content: &content,
                replace: "替换(&R)",
                replace_all: "全部替换(&A)",
                skip: "跳过(&S)",
                skip_all: "全部跳过(&L)",
                rename_all: "全部重命名(&N)",
                cancel: "取消",
            },
        };
        let owner = self.task_window();
        if let Some(choice) = crate::platform::show_overwrite_prompt(&prompt, &self.app, owner.as_ref(), &self.cancellation) {
            return single_prompt_decision(choice);
        }
        self.prompt_chained_decision(conflict)
    }

    /// Fallback for platforms without a single native dialog that can hold
    /// every choice: three-button message boxes chained through "More options".
    fn prompt_chained_decision(&self, conflict: &zmanager_core::safety::OverwriteConflict) -> OverwritePromptDecision {
        let (title, message, replace_this, replace_all, more_options) = match self.locale {
            InteractiveOverwriteLocale::English => (
                "Confirm file replacement",
                format!(
                    "The destination already contains an item.\n\nExisting item:\n{}\n\nArchive item:\n{}\n\nChoose how to continue.",
                    conflict.destination_path.display(),
                    conflict.archive_path,
                ),
                "Replace this",
                "Replace all",
                "More options",
            ),
            InteractiveOverwriteLocale::SimplifiedChinese => (
                "确认替换文件",
                format!(
                    "目标位置已经存在项目。\n\n现有项目：\n{}\n\n归档项目：\n{}\n\n请选择继续方式。",
                    conflict.destination_path.display(),
                    conflict.archive_path,
                ),
                "替换此项",
                "全部替换",
                "更多选项",
            ),
        };
        match primary_prompt_decision(
            self.show_prompt(title, message, MessageDialogButtons::YesNoCancelCustom(replace_this.into(), replace_all.into(), more_options.into())),
            replace_this,
            replace_all,
            more_options,
        ) {
            Some(OverwritePromptDecision::MoreOptions) => self.prompt_more_options(),
            Some(decision) => decision,
            None => OverwritePromptDecision::Quit,
        }
    }

    fn prompt_more_options(&self) -> OverwritePromptDecision {
        let (title, message, skip_this, skip_all, rename_all) = match self.locale {
            InteractiveOverwriteLocale::English => {
                ("Extraction conflict", "Choose what should happen to this and later conflicts.", "Skip this", "Skip all", "Rename all")
            }
            InteractiveOverwriteLocale::SimplifiedChinese => ("提取冲突", "请选择此冲突及后续冲突的处理方式。", "跳过此项", "全部跳过", "全部重命名"),
        };
        match options_prompt_decision(
            self.show_prompt(title, message.into(), MessageDialogButtons::YesNoCancelCustom(skip_this.into(), skip_all.into(), rename_all.into())),
            skip_this,
            skip_all,
            rename_all,
        ) {
            Some(decision) => decision,
            None => OverwritePromptDecision::Quit,
        }
    }
}

fn primary_prompt_decision(result: MessageDialogResult, replace_this: &str, replace_all: &str, more_options: &str) -> Option<OverwritePromptDecision> {
    match result {
        MessageDialogResult::Custom(choice) if choice == replace_this => Some(OverwritePromptDecision::Replace),
        MessageDialogResult::Custom(choice) if choice == replace_all => Some(OverwritePromptDecision::ReplaceAll),
        MessageDialogResult::Custom(choice) if choice == more_options => Some(OverwritePromptDecision::MoreOptions),
        _ => None,
    }
}

fn options_prompt_decision(result: MessageDialogResult, skip_this: &str, skip_all: &str, rename_all: &str) -> Option<OverwritePromptDecision> {
    match result {
        MessageDialogResult::Custom(choice) if choice == skip_this => Some(OverwritePromptDecision::Skip),
        MessageDialogResult::Custom(choice) if choice == skip_all => Some(OverwritePromptDecision::SkipAll),
        MessageDialogResult::Custom(choice) if choice == rename_all => Some(OverwritePromptDecision::RenameAll),
        _ => None,
    }
}

fn single_prompt_decision(choice: crate::platform::OverwritePromptChoice) -> OverwritePromptDecision {
    match choice {
        crate::platform::OverwritePromptChoice::Replace => OverwritePromptDecision::Replace,
        crate::platform::OverwritePromptChoice::ReplaceAll => OverwritePromptDecision::ReplaceAll,
        crate::platform::OverwritePromptChoice::Skip => OverwritePromptDecision::Skip,
        crate::platform::OverwritePromptChoice::SkipAll => OverwritePromptDecision::SkipAll,
        crate::platform::OverwritePromptChoice::RenameAll => OverwritePromptDecision::RenameAll,
        crate::platform::OverwritePromptChoice::Cancel => OverwritePromptDecision::Quit,
    }
}

fn existing_item_details(path: &Path) -> OverwriteItemDetails {
    let metadata = std::fs::symlink_metadata(path).ok();
    OverwriteItemDetails {
        is_directory: metadata.as_ref().is_some_and(|metadata| metadata.is_dir()),
        size: metadata.as_ref().filter(|metadata| metadata.is_file()).map(|metadata| metadata.len()),
        modified: metadata.as_ref().and_then(|metadata| metadata.modified().ok()).and_then(crate::platform::format_local_time),
    }
}

/// Drops the Windows verbatim prefix (`\\?\`, `\\?\UNC\`) the engine uses for
/// long paths, which is noise in a path shown to the user.
fn display_path(path: &Path) -> String {
    let path = path.display().to_string();
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") { format!(r"\\{unc}") } else { path.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(path) }
}

/// Parses a listing `modified` value: Unix seconds, optionally with a
/// fractional part (`"1700000000"`, `"-2.25"`). The fraction is dropped because
/// the prompt shows whole seconds.
fn parse_listing_time(value: &str) -> Option<SystemTime> {
    let seconds: i64 = value.split('.').next()?.parse().ok()?;
    let magnitude = std::time::Duration::from_secs(seconds.unsigned_abs());
    if seconds >= 0 { UNIX_EPOCH.checked_add(magnitude) } else { UNIX_EPOCH.checked_sub(magnitude) }
}

fn overwrite_prompt_content(
    locale: InteractiveOverwriteLocale,
    existing_path: &str,
    existing: &OverwriteItemDetails,
    archive_path: &str,
    incoming: &OverwriteItemDetails,
) -> String {
    let existing = overwrite_item_block(locale, existing_path, existing);
    let incoming = overwrite_item_block(locale, archive_path, incoming);
    match locale {
        InteractiveOverwriteLocale::English => {
            format!("Would you like to replace the existing item\n{existing}\n\nwith this one from the archive?\n{incoming}")
        }
        InteractiveOverwriteLocale::SimplifiedChinese => format!("是否将现有项目\n{existing}\n\n替换为归档中的此项目？\n{incoming}"),
    }
}

fn overwrite_item_block(locale: InteractiveOverwriteLocale, path: &str, details: &OverwriteItemDetails) -> String {
    let (folder, bytes, modified) = match locale {
        InteractiveOverwriteLocale::English => ("Folder", "bytes", "Modified:"),
        InteractiveOverwriteLocale::SimplifiedChinese => ("文件夹", "字节", "修改时间："),
    };
    let mut block = path.to_owned();
    if details.is_directory {
        block.push_str(&format!("\n{folder}"));
    } else if let Some(size) = details.size {
        block.push_str(&format!("\n{} {bytes}", group_digits(size)));
    }
    if let Some(time) = details.modified.as_deref().filter(|time| !time.is_empty()) {
        block.push_str(&format!("\n{modified} {time}"));
    }
    block
}

fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

fn receive_dialog_result(receiver: &std::sync::mpsc::Receiver<MessageDialogResult>, cancellation: &CancellationToken) -> MessageDialogResult {
    loop {
        if cancellation.is_cancelled() {
            return MessageDialogResult::Cancel;
        }
        match receiver.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(result) => return result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return MessageDialogResult::Cancel,
        }
    }
}

fn apply_prompt_decision(mode: &mut InteractiveOverwriteMode, decision: OverwritePromptDecision) -> zmanager_core::safety::OverwriteDecision {
    match decision {
        OverwritePromptDecision::Replace => zmanager_core::safety::OverwriteDecision::Replace,
        OverwritePromptDecision::ReplaceAll => {
            *mode = InteractiveOverwriteMode::ReplaceAll;
            zmanager_core::safety::OverwriteDecision::Replace
        }
        OverwritePromptDecision::Skip => zmanager_core::safety::OverwriteDecision::Skip,
        OverwritePromptDecision::SkipAll => {
            *mode = InteractiveOverwriteMode::SkipAll;
            zmanager_core::safety::OverwriteDecision::Skip
        }
        OverwritePromptDecision::RenameAll => {
            *mode = InteractiveOverwriteMode::RenameAll;
            zmanager_core::safety::OverwriteDecision::Rename
        }
        OverwritePromptDecision::MoreOptions => zmanager_core::safety::OverwriteDecision::Quit,
        OverwritePromptDecision::Quit => zmanager_core::safety::OverwriteDecision::Quit,
    }
}

impl zmanager_core::safety::OverwriteResolver for InteractiveOverwriteResolver {
    fn decide(&mut self, conflict: &zmanager_core::safety::OverwriteConflict) -> zmanager_core::safety::OverwriteDecision {
        match self.mode {
            InteractiveOverwriteMode::ReplaceAll => return zmanager_core::safety::OverwriteDecision::Replace,
            InteractiveOverwriteMode::SkipAll => return zmanager_core::safety::OverwriteDecision::Skip,
            InteractiveOverwriteMode::RenameAll => return zmanager_core::safety::OverwriteDecision::Rename,
            InteractiveOverwriteMode::Ask => {}
        }

        let decision = self.prompt_decision(conflict);
        if decision == OverwritePromptDecision::Quit {
            self.cancellation.cancel();
        }
        apply_prompt_decision(&mut self.mode, decision)
    }
}

#[cfg(test)]
mod interactive_overwrite_resolver_tests {
    use super::*;

    #[test]
    fn custom_dialog_results_map_to_the_expected_actions() {
        assert_eq!(
            primary_prompt_decision(MessageDialogResult::Custom("Replace this".into()), "Replace this", "Replace all", "More options"),
            Some(OverwritePromptDecision::Replace)
        );
        assert_eq!(
            primary_prompt_decision(MessageDialogResult::Custom("Replace all".into()), "Replace this", "Replace all", "More options"),
            Some(OverwritePromptDecision::ReplaceAll)
        );
        assert_eq!(
            primary_prompt_decision(MessageDialogResult::Custom("More options".into()), "Replace this", "Replace all", "More options"),
            Some(OverwritePromptDecision::MoreOptions)
        );
        assert_eq!(
            options_prompt_decision(MessageDialogResult::Custom("Rename all".into()), "Skip this", "Skip all", "Rename all"),
            Some(OverwritePromptDecision::RenameAll)
        );
        assert_eq!(options_prompt_decision(MessageDialogResult::Cancel, "Skip this", "Skip all", "Rename all"), None);
    }

    #[test]
    fn single_dialog_choices_map_to_the_expected_actions() {
        use crate::platform::OverwritePromptChoice;
        assert_eq!(single_prompt_decision(OverwritePromptChoice::Replace), OverwritePromptDecision::Replace);
        assert_eq!(single_prompt_decision(OverwritePromptChoice::ReplaceAll), OverwritePromptDecision::ReplaceAll);
        assert_eq!(single_prompt_decision(OverwritePromptChoice::Skip), OverwritePromptDecision::Skip);
        assert_eq!(single_prompt_decision(OverwritePromptChoice::SkipAll), OverwritePromptDecision::SkipAll);
        assert_eq!(single_prompt_decision(OverwritePromptChoice::RenameAll), OverwritePromptDecision::RenameAll);
        assert_eq!(single_prompt_decision(OverwritePromptChoice::Cancel), OverwritePromptDecision::Quit);
    }

    #[test]
    fn prompt_content_lists_both_items_with_known_details() {
        let existing = OverwriteItemDetails { is_directory: false, size: Some(1_234_567), modified: Some("2026-09-28 10:11:12".into()) };
        let incoming = OverwriteItemDetails { is_directory: false, size: Some(42), modified: None };
        assert_eq!(
            overwrite_prompt_content(InteractiveOverwriteLocale::English, r"C:\out\a.txt", &existing, "dir/a.txt", &incoming),
            "Would you like to replace the existing item\nC:\\out\\a.txt\n1,234,567 bytes\nModified: 2026-09-28 10:11:12\n\nwith this one from the archive?\ndir/a.txt\n42 bytes"
        );
        let folder = OverwriteItemDetails { is_directory: true, size: None, modified: None };
        assert_eq!(overwrite_item_block(InteractiveOverwriteLocale::SimplifiedChinese, "dir", &folder), "dir\n文件夹");
        assert_eq!(overwrite_item_block(InteractiveOverwriteLocale::English, "unknown", &OverwriteItemDetails::default()), "unknown");
    }

    #[test]
    fn displayed_paths_drop_the_verbatim_prefix() {
        assert_eq!(display_path(Path::new(r"\\?\C:\out\a.txt")), r"C:\out\a.txt");
        assert_eq!(display_path(Path::new(r"\\?\UNC\server\share\a.txt")), r"\\server\share\a.txt");
        assert_eq!(display_path(Path::new(r"C:\out\a.txt")), r"C:\out\a.txt");
    }

    #[test]
    fn listing_times_parse_as_unix_seconds() {
        assert_eq!(parse_listing_time("1700000000"), Some(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)));
        assert_eq!(parse_listing_time("1700000000.25"), Some(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)));
        assert_eq!(parse_listing_time("-2.75"), Some(UNIX_EPOCH - std::time::Duration::from_secs(2)));
        assert_eq!(parse_listing_time("2026-09-28"), None);
        assert_eq!(parse_listing_time(""), None);
    }

    #[test]
    fn digit_grouping_inserts_thousands_separators() {
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(1000), "1,000");
        assert_eq!(group_digits(12_345_678), "12,345,678");
    }

    #[test]
    fn overwrite_modes_apply_to_this_and_later_conflicts() {
        let mut mode = InteractiveOverwriteMode::Ask;
        assert_eq!(apply_prompt_decision(&mut mode, OverwritePromptDecision::Replace), zmanager_core::safety::OverwriteDecision::Replace);
        assert_eq!(mode, InteractiveOverwriteMode::Ask);

        assert_eq!(apply_prompt_decision(&mut mode, OverwritePromptDecision::ReplaceAll), zmanager_core::safety::OverwriteDecision::Replace);
        assert_eq!(mode, InteractiveOverwriteMode::ReplaceAll);
        assert_eq!(apply_prompt_decision(&mut mode, OverwritePromptDecision::Replace), zmanager_core::safety::OverwriteDecision::Replace);

        mode = InteractiveOverwriteMode::Ask;
        assert_eq!(apply_prompt_decision(&mut mode, OverwritePromptDecision::SkipAll), zmanager_core::safety::OverwriteDecision::Skip);
        assert_eq!(mode, InteractiveOverwriteMode::SkipAll);
        assert_eq!(apply_prompt_decision(&mut mode, OverwritePromptDecision::Skip), zmanager_core::safety::OverwriteDecision::Skip);

        mode = InteractiveOverwriteMode::Ask;
        assert_eq!(apply_prompt_decision(&mut mode, OverwritePromptDecision::RenameAll), zmanager_core::safety::OverwriteDecision::Rename);
        assert_eq!(mode, InteractiveOverwriteMode::RenameAll);
        assert_eq!(apply_prompt_decision(&mut mode, OverwritePromptDecision::RenameAll), zmanager_core::safety::OverwriteDecision::Rename);
    }

    #[test]
    fn cancellation_wakes_a_waiting_dialog_result() {
        let token = CancellationToken::new();
        token.cancel();
        let (_sender, receiver) = std::sync::mpsc::sync_channel(1);
        assert_eq!(receive_dialog_result(&receiver, &token), MessageDialogResult::Cancel);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_extract_job(
    archive_path: &str,
    destination_path: &str,
    entry_paths: &[String],
    excluded_entry_paths: &[String],
    password: Option<String>,
    recipient_private_key: Option<zmanager_core::secrets::SecretBytes>,
    mut policy: ExtractionPolicy,
    deduplicate_root: bool,
    tzap_restore_options: TzapRestoreOptions,
    token: &CancellationToken,
    sink: &mut JobEventCollector,
    kind: JobKindDto,
    diagnostics: Option<&crate::diagnostics::DiagnosticLog>,
    app: Option<AppHandle>,
    locale: Option<String>,
) -> Result<JobTerminalSummaryDto, CommandErrorDto> {
    let started_kind = match kind {
        JobKindDto::ZipExtract => zmanager_core::jobs::JobKind::ZipExtract,
        JobKindDto::TarZstdExtract => zmanager_core::jobs::JobKind::TarZstdExtract,
        JobKindDto::SevenZExtract => zmanager_core::jobs::JobKind::SevenZExtract,
        JobKindDto::RarExtract => zmanager_core::jobs::JobKind::RarExtract,
        JobKindDto::TzapExtract => zmanager_core::jobs::JobKind::TzapExtract,
        JobKindDto::AppleArchiveExtract => zmanager_core::jobs::JobKind::AppleArchiveExtract,
        _ => zmanager_core::jobs::JobKind::ArchiveExtract,
    };

    let engine_res = zmanager_core::engine::create_default_engine();
    match engine_res {
        Ok(engine) => {
            let open_res = engine.open(
                zmanager_core::engine::ArchiveSource::from_path_autodetect(archive_path),
                zmanager_core::engine::OpenOptions {
                    password: password.clone(),
                    recipient_key_bytes: recipient_private_key.as_ref().map(|key| vec![key.expose_secret().to_vec()]),
                    ..Default::default()
                },
            );
            match open_res {
                Ok(mut handle) => {
                    let mut overwrite_resolver =
                        app.map(|app| InteractiveOverwriteResolver::new(app, sink.job_id().to_owned(), token.clone(), locale.as_deref()));
                    // Listing up front lets both branches know real sizes
                    // (and, for the selected branch, real EntryIds) before
                    // Started fires, so the job carries a real total_bytes
                    // and the UI can render an actual moving percentage
                    // instead of an indeterminate bar that only ever jumps
                    // to 100% at completion.
                    let listing = handle.list().ok().map(Arc::new);
                    if deduplicate_root
                        && !policy.flatten_paths
                        && let Some(listing) = &listing
                    {
                        let included = ArchivePathSet::new(entry_paths);
                        let excluded = ArchivePathSet::new(excluded_entry_paths);
                        let entries =
                            listing.entries.iter().filter(|entry| (entry_paths.is_empty() || included.covers(&entry.path)) && !excluded.covers(&entry.path));
                        if has_single_extraction_root(entries) {
                            policy.strip_components = policy.strip_components.saturating_add(1);
                        }
                    }
                    if let Some(resolver) = overwrite_resolver.as_mut() {
                        resolver.archive_listing = listing.clone();
                    }
                    if entry_paths.is_empty() {
                        // Best-effort total, mirroring how 7-Zip's own CHandler::Extract
                        // sums importantTotalUnpacked: entries without a known size (a
                        // directory, or a format that just doesn't report one) contribute
                        // 0 rather than poisoning the whole sum to "unknown". A total
                        // that's missing a few entries' bytes still drives a real,
                        // mostly-accurate progress bar; None forces an indeterminate one.
                        let excluded = ArchivePathSet::new(excluded_entry_paths);
                        let total_bytes = listing.as_ref().map(|listing| {
                            listing
                                .entries
                                .iter()
                                .filter(|entry| !excluded.covers(&entry.path))
                                .fold(0_u64, |total, entry| total.saturating_add(entry.size.unwrap_or(0)))
                        });
                        if let Some(listing) = listing.as_ref() {
                            sink.emit_direct(JobEventDto {
                                event_type: JobEventKindDto::Started,
                                job_kind: Some(kind),
                                phase: None,
                                code: None,
                                hint: None,
                                severity: None,
                                retryable: None,
                                path: None,
                                bytes: None,
                                total_bytes,
                                total_bytes_processed: None,
                                entries: Some(0),
                                total_entries: Some(listing.entries.iter().filter(|entry| !excluded.covers(&entry.path)).count()),
                                message: None,
                            });
                        }
                        sink.emit(JobEvent::Started { kind: started_kind, total_bytes });
                        let mut options = zmanager_core::engine::ExtractOptions {
                            destination: PathBuf::from(destination_path),
                            policy,
                            recipient_key_bytes: recipient_private_key.as_ref().map(|k| vec![k.expose_secret().to_vec()]),
                            tzap_password: password.clone(),
                            tzap_restore_options: Some(tzap_restore_options),
                            cancellation: Some(token.clone()),
                            event_sink: Some(sink),
                            overwrite_resolver: overwrite_resolver.as_mut().map(|resolver| resolver as &mut dyn zmanager_core::safety::OverwriteResolver),
                            ..Default::default()
                        };
                        let result = handle.extract(&mut options);
                        result
                            .map(|report| JobTerminalSummaryDto {
                                written_entries: usize::try_from(report.written_entries).unwrap_or(usize::MAX),
                                skipped_entries: Some(usize::try_from(report.skipped_entries).unwrap_or(usize::MAX)),
                                partial: report.partial,
                                written_bytes: report.written_bytes,
                                warnings: report.warnings,
                            })
                            .map_err(|error| {
                                record_archive_error_context(diagnostics, sink.job_id(), "extract", kind, &error);
                                if token.is_cancelled() {
                                    CommandErrorDto::cancelled("Extraction cancelled.")
                                } else {
                                    crate::platform::archive_error::map_engine_error(error)
                                }
                            })
                    } else {
                        match listing {
                            Some(listing) => {
                                // A selected folder selects its whole subtree: the engine
                                // extracts exactly the IDs it is given, so a folder passed
                                // alone would only be created empty.
                                let selection = ArchivePathSet::new(entry_paths).select(&listing.entries, |entry| entry.path.as_str());
                                let selected = selection.as_deref().unwrap_or_default();
                                let entry_ids: Vec<EntryId> = selected.iter().map(|entry| entry.id).collect();
                                // Best-effort total: an entry with an unknown size (see the
                                // whole-archive branch above) contributes 0 rather than
                                // making the whole selection's total unknown.
                                let total_bytes = Some(selected.iter().fold(0_u64, |total, entry| total.saturating_add(entry.size.unwrap_or(0))));
                                // JobEvent::Started (the zmanager-core enum) has
                                // no total_entries field, so emit the raw DTO
                                // first to retain the file-count fallback. Then
                                // emit the enum-based Started so the engine's
                                // core-progress tracker learns the byte total.
                                sink.emit_direct(JobEventDto {
                                    event_type: JobEventKindDto::Started,
                                    job_kind: Some(kind),
                                    phase: None,
                                    code: None,
                                    hint: None,
                                    severity: None,
                                    retryable: None,
                                    path: None,
                                    bytes: None,
                                    total_bytes,
                                    total_bytes_processed: None,
                                    entries: Some(0),
                                    total_entries: Some(entry_ids.len()),
                                    message: None,
                                });
                                sink.emit(JobEvent::Started { kind: started_kind, total_bytes });
                                if let Err(missing) = selection {
                                    Err(CommandErrorDto::not_found(format!("archive entry not found: {missing}"), None))
                                } else {
                                    let mut options = SelectedExtractOptions {
                                        destination: PathBuf::from(destination_path),
                                        policy,
                                        tzap_restore_options: Some(tzap_restore_options),
                                        cancellation: Some(token.clone()),
                                        event_sink: Some(sink),
                                        overwrite_resolver: overwrite_resolver
                                            .as_mut()
                                            .map(|resolver| resolver as &mut dyn zmanager_core::safety::OverwriteResolver),
                                    };
                                    let result = handle.extract_selected_many(&entry_ids, &mut options);
                                    result
                                        .map(|report| JobTerminalSummaryDto {
                                            written_entries: usize::try_from(report.written_entries).unwrap_or(usize::MAX),
                                            skipped_entries: Some(usize::try_from(report.skipped_entries).unwrap_or(usize::MAX)),
                                            partial: report.partial,
                                            written_bytes: report.written_bytes,
                                            warnings: report.warnings,
                                        })
                                        .map_err(|error| {
                                            record_archive_error_context(diagnostics, sink.job_id(), "extract", kind, &error);
                                            if token.is_cancelled() {
                                                CommandErrorDto::cancelled("Extraction cancelled.")
                                            } else {
                                                crate::platform::archive_error::map_engine_error(error)
                                            }
                                        })
                                }
                            }
                            None => {
                                sink.emit(JobEvent::Started { kind: started_kind, total_bytes: None });
                                Err(CommandErrorDto::invalid_request("unable to list archive contents for the selected extraction"))
                            }
                        }
                    }
                }
                Err(err) => {
                    sink.emit(JobEvent::Started { kind: started_kind, total_bytes: None });
                    record_archive_error_context(diagnostics, sink.job_id(), "extract", kind, &err);
                    Err(crate::platform::archive_error::map_engine_error(err))
                }
            }
        }
        Err(err) => {
            sink.emit(JobEvent::Started { kind: started_kind, total_bytes: None });
            record_archive_error_context(diagnostics, sink.job_id(), "extract", kind, &err);
            Err(crate::platform::archive_error::map_engine_error(err))
        }
    }
}

fn has_single_extraction_root<'a>(entries: impl IntoIterator<Item = &'a zmanager_core::engine::EngineEntry>) -> bool {
    let mut root = None;
    for entry in entries {
        let Ok(path) = zmanager_core::safety::normalize_archive_path(&entry.path) else {
            return false;
        };
        let (component, is_nested) = path.split_once('/').map_or((path.as_str(), false), |(component, _)| (component, true));
        if !is_nested && entry.kind != archive_browser::BrowserEntryKind::Directory {
            return false;
        }
        match &root {
            None => root = Some(component.to_owned()),
            Some(root) if root != component => return false,
            Some(_) => {}
        }
    }
    root.is_some()
}

fn complete_job_if_needed(registry: &JobRegistry, job_id: &str, kind: JobKindDto, summary: JobTerminalSummaryDto) {
    let _ = registry.commit_completed(job_id, kind, summary);
}

/// Records the job's last observable engine context only when the result was
/// unsuccessful or partial. Entry names come from the core's archive-relative
/// progress paths; absolute filesystem paths remain redacted by diagnostics.
fn record_job_diagnostic_outcome(
    diagnostics: Option<&crate::diagnostics::DiagnosticLog>,
    registry: &JobRegistry,
    job_id: &str,
    operation: &str,
    kind: JobKindDto,
    outcome: Result<&JobTerminalSummaryDto, &CommandErrorDto>,
) {
    let Some(diagnostics) = diagnostics else {
        return;
    };

    let snapshot = registry.current_job_snapshot(job_id);
    let progress = snapshot.as_ref().map(|snapshot| &snapshot.progress_facts);
    let mut fields = crate::diagnostics::fields([
        ("jobId", serde_json::json!(job_id)),
        ("jobKind", serde_json::json!(kind)),
        ("processedBytes", serde_json::json!(progress.map(|facts| facts.processed_bytes))),
        ("processedEntries", serde_json::json!(progress.map(|facts| facts.processed_entries))),
        ("totalBytes", serde_json::json!(progress.and_then(|facts| facts.total_bytes))),
        ("totalEntries", serde_json::json!(progress.and_then(|facts| facts.total_entries))),
        ("activePhase", serde_json::json!(progress.and_then(|facts| facts.active_phase))),
        ("warningCount", serde_json::json!(progress.map(|facts| facts.warning_count))),
    ]);

    if let Some(entry) = progress.and_then(|facts| facts.current_path.as_deref()).and_then(safe_archive_entry_for_diagnostics) {
        fields.insert("archiveEntry".to_owned(), serde_json::json!(entry));
    }
    if let Some(entries) = progress.map(|facts| facts.recent_paths.as_slice()) {
        let safe_entries = entries.iter().filter_map(|entry| safe_archive_entry_for_diagnostics(entry)).collect::<Vec<_>>();
        if !safe_entries.is_empty() {
            fields.insert("recentArchiveEntries".to_owned(), serde_json::json!(safe_entries.join(" | ")));
        }
    }

    let name = match outcome {
        Err(error) => {
            fields.insert("code".to_owned(), serde_json::json!(error.code));
            fields.insert("failureDetail".to_owned(), serde_json::json!(error.message));
            "jobFailed"
        }
        Ok(summary) => {
            fields.insert("partial".to_owned(), serde_json::json!(summary.partial));
            fields.insert("writtenEntries".to_owned(), serde_json::json!(summary.written_entries));
            fields.insert("skippedEntries".to_owned(), serde_json::json!(summary.skipped_entries));
            fields.insert("writtenBytes".to_owned(), serde_json::json!(summary.written_bytes));
            if !summary.warnings.is_empty() {
                fields.insert("warnings".to_owned(), serde_json::json!(summary.warnings.join(" | ")));
            }
            "jobPartial"
        }
    };
    let _ = diagnostics.record(operation, name, fields);
}

fn record_archive_error_context(
    diagnostics: Option<&crate::diagnostics::DiagnosticLog>,
    job_id: &str,
    operation: &str,
    kind: JobKindDto,
    error: &zmanager_core::engine::ArchiveError,
) {
    let Some(diagnostics) = diagnostics else {
        return;
    };
    let mut fields = crate::diagnostics::fields([
        ("jobId", serde_json::json!(job_id)),
        ("jobKind", serde_json::json!(kind)),
        ("engineErrorKind", serde_json::json!(format!("{:?}", error.kind))),
        ("failureDetail", serde_json::json!(error.message)),
    ]);
    if let Some(file_name) = error.path.as_deref().and_then(Path::file_name).and_then(|name| name.to_str()) {
        fields.insert("failedFileName".to_owned(), serde_json::json!(file_name));
    }
    let _ = diagnostics.record(operation, "engineFailureContext", fields);
}

fn safe_archive_entry_for_diagnostics(entry: &str) -> Option<&str> {
    let path = Path::new(entry);
    if entry.is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_)))
    {
        return None;
    }
    Some(entry)
}

// Runs off the main thread: archive entry extraction to a temporary root.
#[tauri::command(async)]
pub fn preview_entry(
    request: PreviewEntryRequest,
    registry: State<'_, JobRegistry>,
    archive_index_registry: State<'_, ArchiveIndexRegistry>,
) -> Result<PreviewEntryResponse, CommandErrorDto> {
    let archive_path = ensure_non_empty_path(request.archive_path, "archivePath")?;
    let entry_path = ensure_non_empty_path(request.entry_path, "entryPath")?;
    let password = request.password.filter(|value| !value.is_empty()).or_else(|| archive_index_registry.password_for_archive(&archive_path));

    let retain_for_navigation = request.retain_for_navigation;
    let report = archive_browser::preview_entry_with_options(
        archive_path.clone(),
        &entry_path,
        BrowserExtractOptions {
            password: password.as_deref(),
            overwrite: map_overwrite_policy(request.overwrite),
            strip_components: request.strip_components,
            ..BrowserExtractOptions::default()
        },
    )
    .map_err(crate::platform::map_archive_browser_error)?;

    if retain_for_navigation {
        match materialize_nested_archive_companions(&report.cleanup_root, &archive_path, &entry_path, password.as_deref(), request.strip_components) {
            Ok(()) => {}
            Err(error) => {
                let _ = std::fs::remove_dir_all(&report.cleanup_root);
                return Err(error);
            }
        }
    }

    if request.retain_for_navigation {
        if !registry.register_nested_archive_root(report.cleanup_root.clone()) {
            return Err(CommandErrorDto::cancelled("The application is closing."));
        }
    } else {
        registry.replace_preview_root(report.cleanup_root.clone());
    }

    Ok(PreviewEntryResponse {
        cleanup_root: report.cleanup_root.to_string_lossy().to_string(),
        preview_path: report.preview_path.to_string_lossy().to_string(),
        written_bytes: report.written_bytes,
    })
}

fn materialize_nested_archive_companions(
    cleanup_root: &Path,
    parent_archive_path: &str,
    selected_entry_path: &str,
    password: Option<&str>,
    strip_components: usize,
) -> Result<(), CommandErrorDto> {
    if !is_split_archive_volume_path(selected_entry_path) {
        return Ok(());
    }

    let listing = archive_browser::list_entries_with_options(parent_archive_path, BrowserListOptions { password, ..BrowserListOptions::default() })
        .map_err(crate::platform::map_archive_browser_error)?;
    let companions = listing
        .entries
        .into_iter()
        .filter(|entry| {
            matches!(entry.kind, zmanager_core::archive_browser::BrowserEntryKind::File | zmanager_core::archive_browser::BrowserEntryKind::FileCopy)
                && same_split_archive_volume_set(selected_entry_path, &entry.path)
        })
        .map(|entry| entry.path)
        .collect::<Vec<_>>();

    for entry_path in companions {
        if normalize_archive_entry_path(&entry_path) == normalize_archive_entry_path(selected_entry_path) {
            continue;
        }
        archive_browser::extract_entry_with_options(
            parent_archive_path,
            &entry_path,
            cleanup_root,
            BrowserExtractOptions { password, overwrite: OverwritePolicy::Replace, strip_components, ..BrowserExtractOptions::default() },
        )
        .map_err(crate::platform::map_archive_browser_error)?;
    }
    Ok(())
}

fn is_split_archive_volume_path(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    split_archive_volume_prefix(name).is_some()
}

fn same_split_archive_volume_set(selected_path: &str, candidate_path: &str) -> bool {
    let selected_normalized = normalize_archive_entry_path(selected_path);
    let candidate_normalized = normalize_archive_entry_path(candidate_path);
    let selected_parent = selected_normalized.rsplit_once('/').map_or("", |(parent, _)| parent);
    let candidate_parent = candidate_normalized.rsplit_once('/').map_or("", |(parent, _)| parent);
    if selected_parent != candidate_parent {
        return false;
    }

    let selected_name = selected_normalized.rsplit('/').next().unwrap_or(&selected_normalized);
    let candidate_name = candidate_normalized.rsplit('/').next().unwrap_or(&candidate_normalized);
    match (split_archive_volume_prefix(selected_name), split_archive_volume_prefix(candidate_name)) {
        (Some(selected_prefix), Some(candidate_prefix)) => selected_prefix.eq_ignore_ascii_case(candidate_prefix),
        _ => false,
    }
}

fn split_archive_volume_prefix(name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    if let Some(marker) = lower.rfind(".7z.") {
        let suffix = &lower[marker + 4..];
        if suffix.len() == 3 && suffix.bytes().all(|byte| byte.is_ascii_digit()) {
            return Some(&name[..marker + 4]);
        }
    }
    if lower.ends_with(".tzap") {
        let stem_end = name.len() - ".tzap".len();
        let stem = &name[..stem_end];
        let lower_stem = &lower[..stem_end];
        if let Some(marker) = lower_stem.rfind(".vol") {
            let digits = &stem[marker + 4..];
            if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return Some(&name[..marker + 4]);
            }
        }
    }
    None
}

fn normalize_archive_entry_path(path: &str) -> String {
    path.replace('\\', "/").trim_matches('/').to_owned()
}

#[tauri::command]
pub fn open_preview_path(request: OpenPreviewPathRequest, registry: State<'_, JobRegistry>, app: AppHandle) -> Result<(), CommandErrorDto> {
    let path = ensure_non_empty_path(request.preview_path, "previewPath")?;
    let path = registry.preview_path_for_open(Path::new(&path)).ok_or_else(|| CommandErrorDto::not_found("preview entry is no longer available", None))?;
    app.opener()
        .open_path(path.to_string_lossy().into_owned(), None::<String>)
        .map_err(|_| CommandErrorDto::operation_failed("Unable to open the preview entry."))
}

#[tauri::command]
pub fn open_job_output(request: OpenJobOutputRequest, registry: State<'_, JobRegistry>, app: AppHandle) -> Result<(), CommandErrorDto> {
    let path = registry
        .openable_output_path(&request.job_id, &request.action_id, &request.artifact_id)
        .ok_or_else(|| CommandErrorDto::not_found("task output is no longer available", None))?;
    app.opener().open_path(path.to_string_lossy().to_string(), None::<String>).map_err(|_| CommandErrorDto::operation_failed("Unable to open the task output."))
}

#[tauri::command]
pub fn accept_native_file_drag(
    request: NativeFileDragRequest,
    registry: State<'_, JobRegistry>,
    operation_registry: State<'_, crate::native_drag_session::NativeDragOperationRegistry>,
) -> Result<NativeFileDragAcceptanceResponse, CommandErrorDto> {
    let archive_path = ensure_non_empty_path(request.archive_path, "archivePath")?;
    let entry_paths = if request.select_all { normalize_entry_paths(request.entry_paths) } else { normalize_optional_entry_paths(Some(request.entry_paths))? };
    let excluded_entry_paths = normalize_entry_paths(request.excluded_entry_paths);
    if request.select_all && !entry_paths.is_empty() {
        return Err(CommandErrorDto::invalid_request("select-all drag cannot include explicit entry paths"));
    }
    if !request.select_all && !excluded_entry_paths.is_empty() {
        return Err(CommandErrorDto::invalid_request("entry exclusions require select-all drag"));
    }

    let normalized_request = NativeFileDragRequest {
        archive_path,
        entry_paths,
        select_all: request.select_all,
        excluded_entry_paths,
        password: request.password,
        strip_components: request.strip_components,
    };
    let kind = native_drag_job_kind(&normalized_request.archive_path);
    // Keep native drag-out out of the shared accepted-job feed because the
    // initiating frontend owns its handoff. Windows presents the disposable
    // task window only after the destination requests the drag payload.
    let (job, _token) = registry.try_create_unpublished_job(kind).map_err(subscription_error)?;
    let accepted_job =
        crate::job_dto::AcceptedJobEnvelopeDto { acceptance_revision: "0".to_string(), job, origin: crate::job_dto::AcceptedJobOriginDto::NativeDrag };
    registry
        .configure_recovery_facts(
            &accepted_job.job.job_id,
            Some(crate::job_dto::JobRetryDescriptorDto::NativeDrag {
                action_id: "retry-native-drag-password".into(),
                archive_path: normalized_request.archive_path.clone(),
                entry_paths: normalized_request.entry_paths.clone(),
                select_all: normalized_request.select_all,
                excluded_entry_paths: normalized_request.excluded_entry_paths.clone(),
                strip_components: normalized_request.strip_components,
            }),
            Vec::new(),
            Vec::new(),
        )
        .map_err(subscription_error)?;
    let operation_id = match operation_registry.accept(accepted_job.job.job_id.clone(), kind, &normalized_request) {
        Ok(operation_id) => operation_id,
        Err(error) => {
            let command_error = map_native_file_drag_error(error);
            registry.emit_direct_event(&accepted_job.job.job_id, JobEventDto::failed_from_command_error(kind, command_error.clone()));
            return Err(command_error);
        }
    };
    Ok(NativeFileDragAcceptanceResponse { accepted_job, operation_id })
}

#[tauri::command]
pub async fn start_native_file_drag(
    window: tauri::WebviewWindow,
    request: StartNativeFileDragRequest,
    registry: State<'_, JobRegistry>,
    archive_index_registry: State<'_, ArchiveIndexRegistry>,
    drag_registry: State<'_, crate::native_drag_session::NativeDragSessionRegistry>,
    operation_registry: State<'_, crate::native_drag_session::NativeDragOperationRegistry>,
    diagnostics: State<'_, crate::diagnostics::DiagnosticLog>,
) -> Result<NativeFileDragResponse, CommandErrorDto> {
    let operation = operation_registry.take(&request.operation_id, &request.request).map_err(map_native_file_drag_error)?;
    let job_id = operation.job_id;
    let request = request.request;
    let started_at = Instant::now();
    let archive_path = match ensure_non_empty_path(request.archive_path.clone(), "archivePath") {
        Ok(path) => path,
        Err(error) => return Err(fail_native_drag_job(&registry, &job_id, native_drag_job_kind(&request.archive_path), error)),
    };
    let entry_paths =
        match if request.select_all { Ok(normalize_entry_paths(request.entry_paths)) } else { normalize_optional_entry_paths(Some(request.entry_paths)) } {
            Ok(paths) => paths,
            Err(error) => return Err(fail_native_drag_job(&registry, &job_id, native_drag_job_kind(&archive_path), error)),
        };
    let excluded_entry_paths = normalize_entry_paths(request.excluded_entry_paths);
    if request.select_all && !entry_paths.is_empty() {
        return Err(fail_native_drag_job(
            &registry,
            &job_id,
            native_drag_job_kind(&archive_path),
            CommandErrorDto::invalid_request("select-all drag cannot include explicit entry paths"),
        ));
    }
    if !request.select_all && !excluded_entry_paths.is_empty() {
        return Err(fail_native_drag_job(
            &registry,
            &job_id,
            native_drag_job_kind(&archive_path),
            CommandErrorDto::invalid_request("entry exclusions require select-all drag"),
        ));
    }
    let password = request.password.filter(|value| !value.is_empty());

    let kind = native_drag_job_kind(&archive_path);
    let cancellation = registry.cancellation_token(&job_id).ok_or_else(|| CommandErrorDto::not_found("native drag job no longer exists", None::<String>))?;
    registry.emit_direct_event(
        &job_id,
        JobEventDto {
            event_type: JobEventKindDto::Started,
            job_kind: Some(kind),
            phase: None,
            code: None,
            hint: None,
            severity: None,
            retryable: None,
            path: None,
            bytes: None,
            total_bytes: None,
            total_bytes_processed: Some(0),
            entries: Some(0),
            total_entries: None,
            message: None,
        },
    );
    if cancellation.is_cancelled() {
        registry.emit_direct_event(&job_id, JobEventDto::cancelled(Some(kind), "Native drag was cancelled before preparation."));
        return Ok(NativeFileDragResponse {
            outcome: NativeFileDragOutcomeDto::Cancelled,
            session_id: None,
            job_id: job_id.clone(),
            dragged_entries: Vec::new(),
        });
    }
    let mut prepared_handle = None;
    let prepared = (|| -> Result<(Vec<crate::platform::NativeFileDragItem>, &'static str), CommandErrorDto> {
        let mut prepare_uncached = || {
            let mut handle = open_drag_archive(Path::new(&archive_path), password.as_deref())?;
            let listing = archive_browser::list_entries_from_engine_handle(&mut handle).map_err(crate::platform::map_archive_browser_error)?;
            let items = native_drag_items_from_listing(&listing.entries, &entry_paths, request.strip_components, request.select_all, &excluded_entry_paths)?;
            prepared_handle = Some(handle);
            Ok::<_, CommandErrorDto>(items)
        };
        Ok(if request.select_all {
            match archive_index_registry.drag_all_entries(&archive_path, &excluded_entry_paths)? {
                Some(entries) => (native_drag_items_from_cached_entries(&entries, request.strip_components)?, "archiveIndexAll"),
                None => (prepare_uncached()?, "coreFallbackAll"),
            }
        } else {
            match archive_index_registry.drag_entries(&archive_path, &entry_paths)? {
                Some(entries) => (native_drag_items_from_cached_entries(&entries, request.strip_components)?, "archiveIndex"),
                None => (prepare_uncached()?, "coreFallback"),
            }
        })
    })();
    let (drag_items, preparation_source) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => return Err(fail_native_drag_job(&registry, &job_id, native_drag_job_kind(&archive_path), error)),
    };
    if cancellation.is_cancelled() {
        registry.emit_direct_event(&job_id, JobEventDto::cancelled(Some(kind), "Native drag was cancelled before native start."));
        return Ok(NativeFileDragResponse {
            outcome: NativeFileDragOutcomeDto::Cancelled,
            session_id: None,
            job_id: job_id.clone(),
            dragged_entries: drag_items.iter().map(|item| item.entry_path.clone()).collect(),
        });
    }
    let total_entries = drag_items.len();
    let streamable_entry_count = drag_items.iter().filter(|item| item.kind == crate::platform::NativeFileDragItemKind::File).count();
    let total_bytes = drag_items
        .iter()
        .filter(|item| item.kind == crate::platform::NativeFileDragItemKind::File)
        .map(|item| item.size)
        .try_fold(0_u64, |total, size| size.map(|value| total.saturating_add(value)));
    let _ = diagnostics.record(
        "nativeDrag",
        "prepared",
        crate::diagnostics::fields([
            ("elapsedMs", serde_json::Value::from(u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX))),
            ("preparedEntryCount", serde_json::Value::from(drag_items.len())),
            ("requestedEntryCount", serde_json::Value::from(entry_paths.len())),
            ("selectAll", serde_json::Value::Bool(request.select_all)),
            ("excludedEntryCount", serde_json::Value::from(excluded_entry_paths.len())),
            ("source", serde_json::Value::String(preparation_source.to_string())),
        ]),
    );
    registry.emit_direct_event(
        &job_id,
        JobEventDto {
            event_type: JobEventKindDto::PhaseStarted,
            job_kind: Some(kind),
            phase: Some(JobPhaseDto::EmittingPayload),
            code: None,
            hint: None,
            severity: None,
            retryable: None,
            path: None,
            bytes: None,
            total_bytes,
            total_bytes_processed: Some(0),
            entries: Some(0),
            total_entries: Some(total_entries),
            message: None,
        },
    );
    let stream_archive_path = archive_path.clone();
    let stream_password = password.clone();
    let successful_streams = Arc::new(Mutex::new(HashSet::<String>::new()));
    let streamed_bytes = Arc::new(AtomicU64::new(0));
    let stream_failure = Arc::new(Mutex::new(None::<CommandErrorDto>));
    let provider_successes = Arc::clone(&successful_streams);
    let provider_streamed_bytes = Arc::clone(&streamed_bytes);
    let provider_failure = Arc::clone(&stream_failure);
    let provider_registry = registry.inner().clone();
    let provider_job_id = job_id.clone();
    let provider_total_entries = total_entries;
    let provider_total_bytes = total_bytes;
    let provider_cancellation = cancellation.clone();
    let stream_provider: crate::platform::NativeFileDragStreamProvider = Arc::new(move |entry_path, writer| {
        if provider_cancellation.is_cancelled() {
            return Err(native_file_drag_error_from_command(CommandErrorDto::cancelled("Native drag was cancelled.")));
        }
        let mut cancellable_writer = NativeDragCancellationWriter { inner: writer, cancellation: &provider_cancellation };
        let result = stream_native_drag_entry(&stream_archive_path, stream_password.as_deref(), entry_path, &mut cancellable_writer);
        match &result {
            Ok(written_bytes) => {
                let is_new = provider_successes.lock().unwrap_or_else(|error| error.into_inner()).insert(entry_path.to_string());
                if is_new {
                    let processed_bytes = provider_streamed_bytes.fetch_add(*written_bytes, AtomicOrdering::Relaxed).saturating_add(*written_bytes);
                    let processed_entries = provider_successes.lock().unwrap_or_else(|error| error.into_inner()).len();
                    provider_registry.emit_direct_event(
                        &provider_job_id,
                        JobEventDto {
                            event_type: JobEventKindDto::EntryFinished,
                            job_kind: Some(kind),
                            phase: Some(JobPhaseDto::EmittingPayload),
                            code: None,
                            hint: None,
                            severity: None,
                            retryable: None,
                            path: Some(entry_path.to_owned()),
                            bytes: Some(*written_bytes),
                            total_bytes: provider_total_bytes,
                            total_bytes_processed: Some(processed_bytes),
                            entries: Some(processed_entries),
                            total_entries: Some(provider_total_entries),
                            message: None,
                        },
                    );
                }
            }
            Err(error) => {
                let mut failure = provider_failure.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if failure.is_none() {
                    *failure = Some(error.clone());
                }
            }
        }
        result.map_err(native_file_drag_error_from_command)
    });

    let batch_provider: Option<crate::platform::NativeFileDragBatchProvider> = if request.select_all || streamable_entry_count > 1 {
        let archive_path = archive_path.clone();
        let batch_registry = registry.inner().clone();
        let batch_job_id = job_id.clone();
        let batch_cancellation = cancellation.clone();
        let batch_successes = Arc::clone(&successful_streams);
        let batch_bytes = Arc::clone(&streamed_bytes);
        let strip_components = request.strip_components;
        let prepared_handle = Mutex::new(prepared_handle);
        Some(Arc::new(move |root, items| {
            let mut handle = match prepared_handle.lock().unwrap_or_else(|error| error.into_inner()).take() {
                Some(handle) => handle,
                None => open_drag_archive(Path::new(&archive_path), password.as_deref()).map_err(native_file_drag_error_from_command)?,
            };
            let mut sink = JobEventCollector::new(&batch_registry, batch_job_id.clone());
            let Some(written_bytes) = extract_native_drag_batch(&mut handle, root, items, strip_components, &batch_cancellation, &mut sink)
                .map_err(native_file_drag_error_from_command)?
            else {
                return Ok(false);
            };
            batch_bytes.store(written_bytes, AtomicOrdering::Relaxed);
            batch_successes
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .extend(items.iter().filter(|item| item.kind == crate::platform::NativeFileDragItemKind::File).map(|item| item.entry_path.clone()));
            Ok(true)
        }))
    } else {
        None
    };
    let settle_cancellation = cancellation.clone();
    let start_result = crate::platform::run_native_file_drag(
        crate::platform::NativeFileDragRun {
            batch_provider,
            window: window.clone(),
            items: drag_items.clone(),
            drag_registry: drag_registry.inner().clone(),
            job_registry: registry.inner().clone(),
            cancellation: cancellation.clone(),
            job_id: job_id.clone(),
            job_kind: kind,
        },
        stream_provider,
    )
    .await;

    // Cancelling from the task window interrupts extraction, which the drop
    // target sees as a failed transfer. Settle that as a cancelled Job so the
    // task window closes instead of reporting an error.
    let cancelled_response = || {
        registry.emit_direct_event(&job_id, JobEventDto::cancelled(Some(kind), "Native drag was cancelled."));
        NativeFileDragResponse { outcome: NativeFileDragOutcomeDto::Cancelled, session_id: None, job_id: job_id.clone(), dragged_entries: Vec::new() }
    };
    if start_result.is_err() && settle_cancellation.is_cancelled() {
        return Ok(cancelled_response());
    }
    let start = match start_result.map_err(|error| {
        let mapped = map_native_file_drag_error(error);
        let _ = diagnostics.record(
            "nativeDrag",
            "failed",
            crate::diagnostics::fields([
                ("code", serde_json::Value::String(mapped.code.to_string())),
                ("elapsedMs", serde_json::Value::from(u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX))),
            ]),
        );
        mapped
    }) {
        Ok(start) => start,
        Err(error) => return Err(fail_native_drag_job(&registry, &job_id, native_drag_job_kind(&archive_path), error)),
    };
    if let Some(error) = stream_failure.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone() {
        if settle_cancellation.is_cancelled() {
            return Ok(cancelled_response());
        }
        let _ = diagnostics.record(
            "nativeDrag",
            "streamFailed",
            crate::diagnostics::fields([
                ("code", serde_json::Value::String(error.code.to_string())),
                ("elapsedMs", serde_json::Value::from(u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX))),
            ]),
        );
        return Err(fail_native_drag_job(&registry, &job_id, native_drag_job_kind(&archive_path), error));
    }

    let streamed_entry_count = successful_streams.lock().unwrap_or_else(|error| error.into_inner()).len();
    let (mut outcome, session_id) = match start {
        crate::platform::NativeFileDragStart::Pending { session_id } => (NativeFileDragOutcomeDto::Pending, Some(session_id)),
        crate::platform::NativeFileDragStart::Settled { outcome } => (map_native_file_drag_outcome(outcome), None),
    };
    if matches!(outcome, NativeFileDragOutcomeDto::Dropped) && streamed_entry_count < streamable_entry_count {
        if streamed_entry_count == 0 {
            outcome = NativeFileDragOutcomeDto::NoDrop;
        } else {
            let error =
                CommandErrorDto::operation_failed(format!("The drop target materialized {streamed_entry_count} of {streamable_entry_count} dragged files."));
            return Err(fail_native_drag_job(&registry, &job_id, native_drag_job_kind(&archive_path), error));
        }
    }
    let _ = diagnostics.record(
        "nativeDrag",
        "settled",
        crate::diagnostics::fields([
            ("elapsedMs", serde_json::Value::from(u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX))),
            ("outcome", serde_json::Value::String(format!("{outcome:?}").to_lowercase())),
            ("streamedBytes", serde_json::Value::from(streamed_bytes.load(AtomicOrdering::Relaxed))),
            ("streamedEntryCount", serde_json::Value::from(streamed_entry_count)),
        ]),
    );
    match outcome {
        NativeFileDragOutcomeDto::Dropped => {
            let _ = registry.commit_completed(
                &job_id,
                native_drag_job_kind(&archive_path),
                JobTerminalSummaryDto {
                    written_entries: total_entries,
                    skipped_entries: None,
                    partial: false,
                    written_bytes: streamed_bytes.load(AtomicOrdering::Relaxed),
                    warnings: Vec::new(),
                },
            );
        }
        NativeFileDragOutcomeDto::Cancelled | NativeFileDragOutcomeDto::NoDrop => {
            registry.emit_direct_event(
                &job_id,
                JobEventDto {
                    event_type: JobEventKindDto::Cancelled,
                    job_kind: Some(native_drag_job_kind(&archive_path)),
                    phase: None,
                    code: Some(constants::COMMAND_ERROR_CANCELLED),
                    hint: None,
                    severity: Some(ErrorSeverityDto::Info),
                    retryable: Some(true),
                    path: None,
                    bytes: None,
                    total_bytes: Some(streamed_bytes.load(AtomicOrdering::Relaxed)),
                    total_bytes_processed: Some(streamed_bytes.load(AtomicOrdering::Relaxed)),
                    entries: Some(streamed_entry_count),
                    total_entries: Some(drag_items.len()),
                    message: Some(
                        if matches!(outcome, NativeFileDragOutcomeDto::NoDrop) {
                            "Native drag did not reach a drop target."
                        } else {
                            "Native drag was cancelled."
                        }
                        .to_owned(),
                    ),
                },
            );
        }
        NativeFileDragOutcomeDto::Pending => {}
    }
    Ok(NativeFileDragResponse { outcome, session_id, job_id, dragged_entries: drag_items.iter().map(|item| item.entry_path.clone()).collect() })
}

#[tauri::command]
pub fn cleanup_preview_roots(request: Option<CleanupNestedArchiveRootRequest>, registry: State<'_, JobRegistry>) -> Result<(), CommandErrorDto> {
    if let Some(request) = request {
        let root = ensure_non_empty_path(request.cleanup_root, "cleanupRoot")?;
        if registry.cleanup_nested_archive_root(Path::new(&root)) {
            Ok(())
        } else {
            Err(CommandErrorDto::not_found("nested archive materialization is no longer available", None))
        }
    } else {
        registry.cleanup_preview_roots();
        Ok(())
    }
}

#[tauri::command]
pub fn test_archive(request: TestArchiveRequest, registry: State<'_, JobRegistry>) -> Result<StartJobResponseDto, CommandErrorDto> {
    start_test_archive_internal(request, &registry)
}

fn start_test_archive_internal(request: TestArchiveRequest, registry: &JobRegistry) -> Result<StartJobResponseDto, CommandErrorDto> {
    let archive_path = ensure_non_empty_path(request.archive_path, "archivePath")?;
    let entry_paths = normalize_optional_entry_paths(request.entry_paths)?;
    let retry_entry_paths = entry_paths.clone();
    let selected_entry_keys = Arc::new(entry_paths.into_iter().collect::<HashSet<_>>());

    let (accepted_job, token) =
        registry.try_accept_job(JobKindDto::TestArchive, crate::job_dto::AcceptedJobOriginDto::MainWindow).map_err(subscription_error)?;
    let response = accepted_job.job.clone();
    registry
        .configure_recovery_facts(
            &response.job_id,
            Some(JobRetryDescriptorDto::TestArchive {
                action_id: "retry-with-password".into(),
                archive_path: archive_path.clone(),
                entry_paths: retry_entry_paths,
            }),
            Vec::new(),
            Vec::new(),
        )
        .map_err(subscription_error)?;
    let registry_for_thread = registry.clone();
    let job_id = response.job_id.clone();

    let password = request.password.filter(|value| !value.is_empty());

    thread::spawn(move || {
        registry_for_thread.emit_direct_event(
            &job_id,
            JobEventDto {
                event_type: JobEventKindDto::Started,
                job_kind: Some(JobKindDto::TestArchive),
                phase: None,
                code: None,
                hint: None,
                severity: None,
                retryable: None,
                path: None,
                bytes: None,
                total_bytes: None,
                total_bytes_processed: None,
                entries: None,
                total_entries: None,
                message: None,
            },
        );

        let result: Result<JobTerminalSummaryDto, CommandErrorDto> = (|| {
            let engine = zmanager_core::engine::create_default_engine().map_err(crate::platform::archive_error::map_engine_error)?;
            let mut handle = engine
                .open(
                    zmanager_core::engine::ArchiveSource::from_path_autodetect(&archive_path),
                    zmanager_core::engine::OpenOptions { password: password.clone(), recipient_key: None, ..Default::default() },
                )
                .map_err(crate::platform::archive_error::map_engine_error)?;
            let selected_paths = selected_entry_keys.iter().cloned().collect::<Vec<_>>();
            let report = handle
                .test(&zmanager_core::engine::TestOptions {
                    selected_paths,
                    recipient_key: None,
                    recipient_key_bytes: None,
                    tzap_x509_trust: None,
                    cancellation: Some(token),
                })
                .map_err(crate::platform::archive_error::map_engine_error)?;
            Ok(JobTerminalSummaryDto {
                written_entries: usize::try_from(report.tested_entries).unwrap_or(usize::MAX),
                skipped_entries: Some(usize::try_from(report.skipped_entries).unwrap_or(usize::MAX)),
                partial: report.skipped_entries > 0 || !report.warnings.is_empty(),
                written_bytes: report.tested_bytes,
                warnings: report.warnings,
            })
        })();

        match result {
            Ok(summary) => {
                let _ = registry_for_thread.commit_completed(&job_id, JobKindDto::TestArchive, summary);
            }
            Err(error) => {
                registry_for_thread.emit_direct_event(&job_id, JobEventDto::failed_from_command_error(JobKindDto::TestArchive, error));
            }
        }
    });

    Ok(response)
}

#[tauri::command]
pub fn subscribe_job(
    request: SubscribeJobRequest,
    on_snapshot: Channel<JobSnapshotEnvelopeDto>,
    window: WebviewWindow,
    registry: State<'_, JobRegistry>,
) -> Result<String, CommandErrorDto> {
    let job_id = request.job_id.trim();
    if job_id.is_empty() {
        return Err(CommandErrorDto::invalid_request("jobId cannot be empty"));
    }
    let owner = window.label().to_string();
    let (subscription_id, snapshots, commands, shared_flow) = registry.register_job_subscription(&owner, job_id).map_err(subscription_error)?;
    let registry = registry.inner().clone();
    let task_subscription_id = subscription_id.clone();
    tauri::async_runtime::spawn(async move {
        forward_latest_values(
            snapshots,
            commands,
            shared_flow,
            |snapshot| snapshot.revision.parse::<u64>().ok(),
            |current| {
                on_snapshot
                    .send(JobSnapshotEnvelopeDto {
                        subscription_id: task_subscription_id.clone(),
                        revision: current.revision.clone(),
                        payload: (*current).clone(),
                    })
                    .map_err(|_| ())
            },
        )
        .await;
        registry.cleanup_subscription(&task_subscription_id);
    });
    Ok(subscription_id)
}

/// One-shot read of a Job's snapshot. Unlike `subscribe_job`, this does not
/// open a live subscription or require the calling window to own the Job, so
/// the Main Window can use it to read a single fact (e.g. output artifacts)
/// about a Job it has already handed off to a task window.
#[tauri::command]
pub fn get_job_snapshot(request: SubscribeJobRequest, registry: State<'_, JobRegistry>) -> Result<DesktopJobSnapshotDto, CommandErrorDto> {
    let job_id = request.job_id.trim();
    if job_id.is_empty() {
        return Err(CommandErrorDto::invalid_request("jobId cannot be empty"));
    }
    registry.current_job_snapshot(job_id).map(|snapshot| (*snapshot).clone()).ok_or_else(|| CommandErrorDto::invalid_request("job_not_found"))
}

#[tauri::command]
pub fn subscribe_job_catalog(
    on_snapshot: Channel<JobCatalogEnvelopeDto>,
    window: WebviewWindow,
    registry: State<'_, JobRegistry>,
) -> Result<String, CommandErrorDto> {
    let owner = window.label().to_string();
    let (subscription_id, snapshots, commands, shared_flow) = registry.register_catalog_subscription(&owner).map_err(subscription_error)?;
    let registry = registry.inner().clone();
    let task_subscription_id = subscription_id.clone();
    tauri::async_runtime::spawn(async move {
        forward_latest_values(
            snapshots,
            commands,
            shared_flow,
            |snapshot| snapshot.catalog_revision.parse::<u64>().ok(),
            |current| {
                on_snapshot
                    .send(JobCatalogEnvelopeDto {
                        subscription_id: task_subscription_id.clone(),
                        revision: current.catalog_revision.clone(),
                        payload: (*current).clone(),
                    })
                    .map_err(|_| ())
            },
        )
        .await;
        registry.cleanup_subscription(&task_subscription_id);
    });
    Ok(subscription_id)
}

#[tauri::command]
pub fn subscribe_accepted_jobs(
    request: SubscribeAcceptedJobsRequest,
    on_accepted_job: Channel<AcceptedJobEnvelopeDto>,
    window: WebviewWindow,
    registry: State<'_, JobRegistry>,
) -> Result<String, CommandErrorDto> {
    let last_revision = if request.last_acceptance_revision.trim().is_empty() {
        0
    } else {
        request
            .last_acceptance_revision
            .trim()
            .parse::<u64>()
            .map_err(|_| CommandErrorDto::invalid_request("lastAcceptanceRevision must be an unsigned decimal string"))?
    };
    let owner = window.label().to_string();
    let (subscription_id, mut snapshots, mut commands) = registry.register_accepted_subscription(&owner).map_err(subscription_error)?;
    let registry = registry.inner().clone();
    let task_subscription_id = subscription_id.clone();
    tauri::async_runtime::spawn(async move {
        let mut last_sent = last_revision;
        loop {
            let current = snapshots.borrow_and_update().clone();
            let mut send_failed = false;
            for accepted in current.iter() {
                let Some(revision) = accepted.acceptance_revision.parse::<u64>().ok() else {
                    continue;
                };
                if revision <= last_sent {
                    continue;
                }
                if on_accepted_job.send(accepted.clone()).is_err() {
                    send_failed = true;
                    break;
                }
                last_sent = revision;
            }
            if send_failed {
                break;
            }
            tokio::select! {
                command = commands.recv() => {
                    if !matches!(command, Some(crate::job_registry::SubscriptionCommand::Ack(_))) {
                        break;
                    }
                }
                changed = snapshots.changed() => {
                    if changed.is_err() {
                        break;
                    }
                }
            }
        }
        registry.cleanup_subscription(&task_subscription_id);
    });
    Ok(subscription_id)
}

#[tauri::command]
pub fn acknowledge_accepted_job(
    request: AcknowledgeAcceptedJobRequest,
    window: WebviewWindow,
    registry: State<'_, JobRegistry>,
) -> Result<(), CommandErrorDto> {
    let job_id = request.job_id.trim();
    if job_id.is_empty() {
        return Err(CommandErrorDto::invalid_request("jobId cannot be empty"));
    }
    let revision = request
        .acceptance_revision
        .trim()
        .parse::<u64>()
        .map_err(|_| CommandErrorDto::invalid_request("acceptanceRevision must be an unsigned decimal string"))?;
    registry.acknowledge_accepted_job(window.label(), job_id, revision).map_err(subscription_error)
}

#[tauri::command]
pub fn register_handoff_coordinator(window: WebviewWindow, registry: State<'_, JobRegistry>) -> Result<String, CommandErrorDto> {
    registry.register_handoff_coordinator(window.label()).map_err(subscription_error)
}

#[tauri::command]
pub fn revoke_handoff_coordinator(
    request: HandoffCoordinatorLeaseRequest,
    window: WebviewWindow,
    registry: State<'_, JobRegistry>,
) -> Result<(), CommandErrorDto> {
    registry.revoke_handoff_coordinator(window.label(), request.lease_id.trim()).map_err(subscription_error)
}

#[tauri::command]
pub fn ack_subscription(request: AckSubscriptionRequest, window: WebviewWindow, registry: State<'_, JobRegistry>) -> Result<(), CommandErrorDto> {
    let revision = request.revision.parse::<u64>().map_err(|_| CommandErrorDto::invalid_request("revision must be an unsigned decimal string"))?;
    registry.acknowledge_subscription(window.label(), request.subscription_id.trim(), revision).map_err(subscription_error)
}

#[tauri::command]
pub fn unsubscribe_job(request: SubscriptionRequest, window: WebviewWindow, registry: State<'_, JobRegistry>) -> Result<(), CommandErrorDto> {
    registry.unsubscribe(window.label(), request.subscription_id.trim()).map_err(subscription_error)
}

pub(crate) fn subscription_error(code: &'static str) -> CommandErrorDto {
    CommandErrorDto::invalid_request(code)
}

fn ensure_task_job_owner(owner: &str, job_id: &str) -> Result<(), CommandErrorDto> {
    if owner == format!("task-{job_id}") {
        return Ok(());
    }
    Err(CommandErrorDto::invalid_request("job_control_forbidden"))
}

#[tauri::command]
pub fn cancel_job(
    request: crate::dto::CancelJobRequest,
    window: WebviewWindow,
    registry: State<'_, JobRegistry>,
    diagnostics: State<'_, crate::diagnostics::DiagnosticLog>,
) -> Result<crate::job_dto::CancelJobResponseDto, CommandErrorDto> {
    let job_id = request.job_id.trim().to_string();
    if job_id.is_empty() {
        return Err(CommandErrorDto::invalid_request("jobId cannot be empty"));
    }
    let owner = window.label().to_string();
    let result = ensure_task_job_owner(&owner, &job_id).and_then(|()| {
        registry.request_cancel(&job_id).ok_or_else(|| {
            CommandErrorDto::not_found(format!("job not found: {job_id}"), Some("The job may have already completed and can be dismissed.".to_string()))
        })
    });
    let _ = diagnostics.record(
        "jobControl",
        if result.is_ok() { "cancelRequested" } else { "cancelRejected" },
        crate::diagnostics::fields([
            ("jobId", serde_json::Value::String(job_id)),
            ("owner", serde_json::Value::String(owner)),
            ("errorCode", serde_json::Value::String(result.as_ref().err().map(|error| error.code.to_owned()).unwrap_or_default())),
        ]),
    );
    result
}

#[tauri::command]
pub fn pause_job(request: PauseJobRequest, window: WebviewWindow, registry: State<'_, JobRegistry>) -> Result<JobControlResponseDto, CommandErrorDto> {
    let job_id = request.job_id.trim().to_string();
    if job_id.is_empty() {
        return Err(CommandErrorDto::invalid_request("jobId cannot be empty"));
    }
    ensure_task_job_owner(window.label(), &job_id)?;

    registry
        .request_pause(&job_id)
        .ok_or_else(|| CommandErrorDto::not_found(format!("job not found: {job_id}"), Some("Start a new job command before pausing.".to_string())))
}

#[tauri::command]
pub fn resume_job(request: ResumeJobRequest, window: WebviewWindow, registry: State<'_, JobRegistry>) -> Result<JobControlResponseDto, CommandErrorDto> {
    let job_id = request.job_id.trim().to_string();
    if job_id.is_empty() {
        return Err(CommandErrorDto::invalid_request("jobId cannot be empty"));
    }
    ensure_task_job_owner(window.label(), &job_id)?;

    registry.request_resume(&job_id).ok_or_else(|| {
        CommandErrorDto::not_found(format!("job not found: {job_id}"), Some("Only jobs that still exist in this session can be resumed.".to_string()))
    })
}

#[tauri::command]
pub fn dismiss_job(request: crate::dto::DismissJobRequest, window: WebviewWindow, registry: State<'_, JobRegistry>) -> Result<(), CommandErrorDto> {
    let job_id = request.job_id.trim().to_string();
    if job_id.is_empty() {
        return Err(CommandErrorDto::invalid_request("jobId cannot be empty"));
    }
    ensure_task_job_owner(window.label(), &job_id)?;

    let snapshot = registry.snapshot(&job_id).ok_or_else(|| {
        CommandErrorDto::not_found(format!("job not found: {job_id}"), Some("Only dismiss jobs that still exist in this session.".to_string()))
    })?;

    if !snapshot.status.is_terminal() {
        return Err(CommandErrorDto::invalid_request(format!("cannot dismiss job {job_id} while it is {:?}", snapshot.status,)));
    }

    let _ = registry.remove_job_if_terminal(&job_id);
    Ok(())
}

pub(crate) fn map_browser_entry_kind(entry: zmanager_core::archive_browser::BrowserEntryKind) -> ArchiveEntryKindDto {
    match entry {
        zmanager_core::archive_browser::BrowserEntryKind::File | zmanager_core::archive_browser::BrowserEntryKind::FileCopy => ArchiveEntryKindDto::File,
        zmanager_core::archive_browser::BrowserEntryKind::Directory => ArchiveEntryKindDto::Directory,
        zmanager_core::archive_browser::BrowserEntryKind::Symlink => ArchiveEntryKindDto::Symlink,
        zmanager_core::archive_browser::BrowserEntryKind::Hardlink => ArchiveEntryKindDto::Hardlink,
        zmanager_core::archive_browser::BrowserEntryKind::Special => ArchiveEntryKindDto::Special,
    }
}

fn map_plan_error(error: PlanError) -> CommandErrorDto {
    CommandErrorDto::invalid_request(error.to_string())
}

pub(crate) fn map_io_error(path: String, source: io::Error) -> CommandErrorDto {
    match source.kind() {
        io::ErrorKind::NotFound => {
            CommandErrorDto::not_found(format!("could not find file or directory: {path}"), Some("Check that the path exists and is accessible.".to_string()))
        }
        _ => CommandErrorDto::io_error(
            format!("I/O failed for {path}: {source}"),
            source.kind() == io::ErrorKind::TimedOut || source.kind() == io::ErrorKind::Interrupted,
        ),
    }
}

fn map_native_file_drag_error(error: crate::platform::NativeFileDragError) -> CommandErrorDto {
    match error.kind {
        crate::platform::NativeFileDragErrorKind::InvalidRequest => CommandErrorDto::invalid_request(error.message),
        crate::platform::NativeFileDragErrorKind::UnsafeArchive => CommandErrorDto::unsafe_archive(error.message),
        crate::platform::NativeFileDragErrorKind::OperationFailed => {
            CommandErrorDto::new(constants::COMMAND_ERROR_OPERATION_FAILED, error.message, error.hint, ErrorSeverityDto::Warning, false)
        }
    }
}

fn native_file_drag_error_from_command(error: CommandErrorDto) -> crate::platform::NativeFileDragError {
    crate::platform::NativeFileDragError::new(error.message, error.hint)
}

fn fail_native_drag_job(registry: &JobRegistry, job_id: &str, kind: JobKindDto, error: CommandErrorDto) -> CommandErrorDto {
    registry.emit_direct_event(job_id, JobEventDto::failed_from_command_error(kind, error.clone()));
    error
}

fn map_native_file_drag_outcome(outcome: crate::platform::NativeFileDragOutcome) -> NativeFileDragOutcomeDto {
    match outcome {
        crate::platform::NativeFileDragOutcome::Dropped => NativeFileDragOutcomeDto::Dropped,
        crate::platform::NativeFileDragOutcome::Cancelled => NativeFileDragOutcomeDto::Cancelled,
        crate::platform::NativeFileDragOutcome::NoDrop => NativeFileDragOutcomeDto::NoDrop,
    }
}

fn native_drag_job_kind(archive_path: &str) -> JobKindDto {
    match zmanager_core::archive_format::detect_archive_format(archive_path) {
        zmanager_core::archive_format::ArchiveFormatKind::Zip | zmanager_core::archive_format::ArchiveFormatKind::SplitZip => JobKindDto::ZipExtract,
        zmanager_core::archive_format::ArchiveFormatKind::TarZst => JobKindDto::TarZstdExtract,
        zmanager_core::archive_format::ArchiveFormatKind::SevenZ => JobKindDto::SevenZExtract,
        zmanager_core::archive_format::ArchiveFormatKind::Rar => JobKindDto::RarExtract,
        zmanager_core::archive_format::ArchiveFormatKind::Tzap => JobKindDto::TzapExtract,
        zmanager_core::archive_format::ArchiveFormatKind::AppleArchive => JobKindDto::AppleArchiveExtract,
        zmanager_core::archive_format::ArchiveFormatKind::RawStream => JobKindDto::RawStreamExtract,
        _ => JobKindDto::ArchiveExtract,
    }
}

fn native_drag_items_from_cached_entries(
    entries: &[ArchiveEntryDto],
    strip_components: usize,
) -> Result<Vec<crate::platform::NativeFileDragItem>, CommandErrorDto> {
    let candidates = entries
        .iter()
        .map(|entry| crate::platform::NativeFileDragCandidate {
            entry_path: entry.path.clone(),
            kind: match entry.kind {
                ArchiveEntryKindDto::Directory => crate::platform::NativeFileDragItemKind::Directory,
                _ => crate::platform::NativeFileDragItemKind::File,
            },
            size: entry.size,
            modified_unix_seconds: entry.modified.as_deref().and_then(|modified| modified.parse::<u64>().ok()),
        })
        .collect::<Vec<_>>();
    crate::platform::prepare_native_file_drag(&candidates, strip_components).map_err(map_native_file_drag_error)
}

fn native_drag_items_from_listing(
    entries: &[zmanager_core::archive_browser::BrowserEntry],
    entry_paths: &[String],
    strip_components: usize,
    select_all: bool,
    excluded_entry_paths: &[String],
) -> Result<Vec<crate::platform::NativeFileDragItem>, CommandErrorDto> {
    use zmanager_core::archive_browser::BrowserEntryKind;

    let is_dragged_entry = |entry: &&zmanager_core::archive_browser::BrowserEntry| matches!(entry.kind, BrowserEntryKind::File | BrowserEntryKind::Directory);
    let selected_entries = if select_all {
        let excluded = ArchivePathSet::new(excluded_entry_paths);
        entries.iter().filter(is_dragged_entry).filter(|entry| !excluded.covers(&entry.path)).collect::<Vec<_>>()
    } else {
        let requested = ArchivePathSet::new(entry_paths);
        let selected = requested.select(entries, |entry| entry.path.as_str()).map_err(|missing| {
            CommandErrorDto::not_found(format!("archive entry not found: {missing}"), Some("Open the archive again or choose a visible entry.".to_string()))
        })?;
        // Regular files are streamed as payloads and directories are carried
        // structurally so drag-out matches selected extraction, including
        // empty directories. A directly selected link or special entry is
        // refused rather than silently dropped.
        if let Some(entry) =
            selected.iter().find(|entry| !matches!(entry.kind, BrowserEntryKind::File | BrowserEntryKind::Directory) && requested.contains(&entry.path))
        {
            return Err(CommandErrorDto::unsupported_format(format!("entry cannot be dragged out as a virtual file: {}", entry.path)));
        }
        let files_and_directories = selected.into_iter().filter(is_dragged_entry).collect::<Vec<_>>();
        if files_and_directories.is_empty() {
            return Err(CommandErrorDto::unsupported_format(format!("selection has no draggable entries: {}", entry_paths.join(", "))));
        }
        files_and_directories
    };

    let mut candidates = Vec::with_capacity(selected_entries.len());
    for entry in selected_entries {
        candidates.push(crate::platform::NativeFileDragCandidate {
            entry_path: entry.path.clone(),
            kind: match entry.kind {
                BrowserEntryKind::Directory => crate::platform::NativeFileDragItemKind::Directory,
                _ => crate::platform::NativeFileDragItemKind::File,
            },
            size: entry.size,
            modified_unix_seconds: entry.modified.as_deref().and_then(|modified| modified.parse::<u64>().ok()),
        });
    }

    crate::platform::prepare_native_file_drag(&candidates, strip_components).map_err(map_native_file_drag_error)
}

fn open_drag_archive(archive_path: &Path, password: Option<&str>) -> Result<zmanager_core::engine::ArchiveHandle, CommandErrorDto> {
    let map_error = crate::platform::archive_error::map_engine_error;
    let engine = zmanager_core::engine::create_default_engine().map_err(map_error)?;
    engine
        .open(
            zmanager_core::engine::ArchiveSource::from_path_autodetect(archive_path),
            zmanager_core::engine::OpenOptions { password: password.map(str::to_owned), ..Default::default() },
        )
        .map_err(map_error)
}

fn extract_native_drag_batch(
    handle: &mut zmanager_core::engine::ArchiveHandle,
    destination: &Path,
    items: &[crate::platform::NativeFileDragItem],
    strip_components: usize,
    cancellation: &CancellationToken,
    sink: &mut JobEventCollector,
) -> Result<Option<u64>, CommandErrorDto> {
    use crate::platform::NativeFileDragItemKind;
    use archive_browser::BrowserEntryKind;

    if cancellation.is_cancelled() {
        return Err(CommandErrorDto::cancelled("Native drag was cancelled."));
    }
    let map_error = crate::platform::archive_error::map_engine_error;
    let policy = ExtractionPolicy { strip_components, ignore_symlinks: true, ..Default::default() };
    let tzap_restore_options = Some(TzapRestoreOptions { policy: TzapRestorePolicy::Content, allow_degraded: true, allow_absolute_symlinks: false });
    let listing = handle.list().map_err(map_error)?;
    let mut pending = items
        .iter()
        .map(|item| {
            let kind = match item.kind {
                NativeFileDragItemKind::File => BrowserEntryKind::File,
                NativeFileDragItemKind::Directory => BrowserEntryKind::Directory,
            };
            (archive_entry_key(&item.entry_path), kind)
        })
        .collect::<std::collections::HashMap<_, _>>();
    let ids: Vec<_> = listing
        .entries
        .iter()
        .filter_map(|entry| {
            let key = archive_entry_key(&entry.path);
            (pending.get(&key) == Some(&entry.kind)).then(|| {
                pending.remove(&key);
                entry.id
            })
        })
        .collect();
    if ids.len() != items.len() {
        return Err(CommandErrorDto::not_found("One or more dragged entries are no longer in the archive.", None::<String>));
    }

    let has_unsupported_entries =
        listing.entries.iter().any(|entry| matches!(entry.kind, BrowserEntryKind::Hardlink | BrowserEntryKind::FileCopy | BrowserEntryKind::Special));
    let draggable_entry_count = listing.entries.iter().filter(|entry| matches!(entry.kind, BrowserEntryKind::File | BrowserEntryKind::Directory)).count();
    let all_draggable_entries_selected = ids.len() == draggable_entry_count && !has_unsupported_entries;
    let report = if all_draggable_entries_selected {
        handle.extract(&mut zmanager_core::engine::ExtractOptions {
            destination: destination.to_path_buf(),
            policy,
            tzap_restore_options,
            cancellation: Some(cancellation.clone()),
            event_sink: Some(sink),
            ..Default::default()
        })
    } else {
        handle.extract_selected_many(
            &ids,
            &mut SelectedExtractOptions {
                destination: destination.to_path_buf(),
                policy,
                tzap_restore_options,
                cancellation: Some(cancellation.clone()),
                event_sink: Some(sink),
                overwrite_resolver: None,
            },
        )
    };
    let report = match report {
        // Some formats expose copy-to-writer without selected extraction.
        // Fall back only when the batch did not create any staged output.
        Err(error)
            if error.kind == zmanager_core::engine::ErrorKind::UnsupportedOperation
                && std::fs::read_dir(destination).is_ok_and(|mut entries| entries.next().is_none()) =>
        {
            return Ok(None);
        }
        result => result.map_err(map_error)?,
    };
    for item in items {
        let output = destination.join(&item.display_path);
        let has_expected_type = std::fs::symlink_metadata(output).is_ok_and(|metadata| match item.kind {
            NativeFileDragItemKind::File => metadata.is_file(),
            NativeFileDragItemKind::Directory => metadata.is_dir(),
        });
        if !has_expected_type {
            return Err(CommandErrorDto::operation_failed(format!("The drag payload did not contain {}.", item.display_path)));
        }
    }
    if cancellation.is_cancelled() {
        return Err(CommandErrorDto::cancelled("Native drag was cancelled."));
    }
    Ok(Some(report.written_bytes))
}

fn stream_native_drag_entry(archive_path: &str, password: Option<&str>, entry_path: &str, output: &mut dyn Write) -> Result<u64, CommandErrorDto> {
    stream_entry_to_writer(Path::new(archive_path), entry_path, output, password)
}

struct NativeDragCancellationWriter<'a> {
    inner: &'a mut dyn Write,
    cancellation: &'a CancellationToken,
}

impl Write for NativeDragCancellationWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.cancellation.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "native drag cancelled"));
        }
        self.inner.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn stream_entry_to_writer(archive_path: &Path, entry_path: &str, output: &mut (dyn Write + '_), password: Option<&str>) -> Result<u64, CommandErrorDto> {
    let mut handle = open_drag_archive(archive_path, password)?;
    let listing = handle.list().map_err(crate::platform::archive_error::map_engine_error)?;
    let target_key = archive_entry_key(entry_path);
    let entry = listing.entries.iter().find(|e| archive_entry_key(&e.path) == target_key).ok_or_else(|| {
        CommandErrorDto::not_found(format!("archive entry not found: {entry_path}"), Some("Open the archive again or choose a visible entry.".to_string()))
    })?;
    let report = handle.copy_entry(entry.id, output).map_err(crate::platform::archive_error::map_engine_error)?;
    Ok(report.written_bytes)
}

fn map_overwrite_policy(policy: crate::dto::OverwritePolicyDto) -> OverwritePolicy {
    match policy {
        crate::dto::OverwritePolicyDto::Refuse => OverwritePolicy::Refuse,
        crate::dto::OverwritePolicyDto::Replace => OverwritePolicy::Replace,
        crate::dto::OverwritePolicyDto::Rename => OverwritePolicy::Rename,
        crate::dto::OverwritePolicyDto::Skip => OverwritePolicy::Skip,
        crate::dto::OverwritePolicyDto::Ask => OverwritePolicy::Ask,
    }
}

fn map_tzap_restore_policy(policy: TzapRestorePolicyDto) -> TzapRestorePolicy {
    match policy {
        TzapRestorePolicyDto::Content => TzapRestorePolicy::Content,
        TzapRestorePolicyDto::Portable => TzapRestorePolicy::Portable,
        TzapRestorePolicyDto::SameOs => TzapRestorePolicy::SameOs,
        TzapRestorePolicyDto::System => TzapRestorePolicy::System,
    }
}

fn extraction_policy(
    overwrite: crate::dto::OverwritePolicyDto,
    strip_components: usize,
    ignore_symlinks: bool,
    excluded_entry_paths: &[String],
) -> ExtractionPolicy {
    ExtractionPolicy {
        overwrite: map_overwrite_policy(overwrite),
        unsafe_file: UnsafeFilePolicy::Reject,
        include_patterns: Vec::new(),
        exclude_patterns: excluded_entry_paths.to_vec(),
        strip_components,
        limits: Default::default(),
        ignore_symlinks,
        flatten_paths: false,
    }
}

fn normalize_non_empty_paths(paths: &[String]) -> Result<Vec<PathBuf>, CommandErrorDto> {
    let mut normalized = Vec::new();

    for path in paths {
        if !path.is_empty() {
            normalized.push(PathBuf::from(path));
        }
    }

    if normalized.is_empty() {
        return Err(CommandErrorDto::invalid_request("at least one source path is required"));
    }

    Ok(normalized)
}

fn normalize_optional_entry_paths(paths: Option<Vec<String>>) -> Result<Vec<String>, CommandErrorDto> {
    let Some(paths) = paths else {
        return Ok(Vec::new());
    };

    let normalized = normalize_entry_paths(paths);

    if normalized.is_empty() {
        return Err(CommandErrorDto::invalid_request("at least one selected entry path is required"));
    }

    Ok(normalized)
}

fn normalize_entry_paths(paths: Vec<String>) -> Vec<String> {
    paths.into_iter().filter(|path| !path.is_empty()).collect()
}

fn validate_source_paths_exist(sources: &[PathBuf]) -> Result<(), CommandErrorDto> {
    for source in sources {
        std::fs::metadata(source).map_err(|source_error| {
            if source_error.kind() == io::ErrorKind::NotFound {
                CommandErrorDto::not_found(
                    format!("source path does not exist: {}", source.to_string_lossy()),
                    Some("Select an existing file or folder before creating an archive.".to_string()),
                )
            } else {
                map_io_error(source.to_string_lossy().to_string(), source_error)
            }
        })?;
    }
    Ok(())
}

pub(crate) fn ensure_non_empty_path(value: String, field: &str) -> Result<String, CommandErrorDto> {
    if value.is_empty() {
        return Err(CommandErrorDto::invalid_request(format!("{field} cannot be empty")));
    }

    Ok(value)
}

fn destination_directory_candidates(path: &str) -> impl Iterator<Item = PathBuf> + '_ {
    let candidate = Path::new(path);
    let parent = candidate.parent().unwrap_or(Path::new(""));
    let dir_name = candidate.file_name().and_then(|value| value.to_str()).unwrap_or(path);
    std::iter::once(candidate.to_path_buf()).chain((2..10_000).map(move |index| parent.join(format!("{dir_name} {index}"))))
}

#[cfg(test)]
fn next_available_destination_directory_path(path: &str) -> String {
    destination_directory_candidates(path)
        .find(|candidate| destination_path_is_available(candidate))
        .map_or_else(|| path.to_owned(), |candidate| candidate.to_string_lossy().into_owned())
}

fn destination_file_candidates(path: &str) -> impl Iterator<Item = PathBuf> + '_ {
    let candidate = Path::new(path);
    let parent = candidate.parent().unwrap_or(Path::new(""));
    let file_name = candidate.file_name().and_then(|value| value.to_str()).unwrap_or(path);
    let (stem, suffix) = split_file_collision_name(file_name);
    std::iter::once(candidate.to_path_buf()).chain((2..10_000).map(move |index| parent.join(format!("{stem} {index}{suffix}"))))
}

fn destination_path_is_available(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

#[cfg(test)]
fn next_available_destination_file_path(path: &str) -> String {
    destination_file_candidates(path)
        .find(|candidate| destination_path_is_available(candidate))
        .map_or_else(|| path.to_owned(), |candidate| candidate.to_string_lossy().into_owned())
}

#[cfg(test)]
pub(crate) fn next_available_destination_path(path: &str) -> String {
    let candidate = Path::new(path);
    if candidate.is_dir() { next_available_destination_directory_path(path) } else { next_available_destination_file_path(path) }
}

fn split_file_collision_name(name: &str) -> (&str, &str) {
    const COMPOUND_SUFFIXES: &[&str] =
        &[".tar.br", ".tar.bz2", ".tar.gz", ".tar.lz", ".tar.lz4", ".tar.lzma", ".tar.lzo", ".tar.lrz", ".tar.xz", ".tar.z", ".tar.zst", ".7z.001"];

    let lower_name = name.to_ascii_lowercase();
    for suffix in COMPOUND_SUFFIXES {
        if lower_name.ends_with(suffix) && name.len() > suffix.len() {
            return name.split_at(name.len() - suffix.len());
        }
    }

    if let Some(dot_index) = name.rfind('.')
        && dot_index > 0
    {
        return name.split_at(dot_index);
    }

    (name, "")
}

#[tauri::command]
pub fn detect_archive_format(request: crate::dto::DetectArchiveFormatRequest) -> crate::dto::DetectArchiveFormatResponse {
    let kind = zmanager_core::archive_format::detect_archive_format(&request.path);
    crate::dto::DetectArchiveFormatResponse { format: crate::dto::ArchiveFormatKindDto::from(kind) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::OverwritePolicyDto;
    use crate::job_dto::JobStatusDto;
    use crate::quick_action::QuickActionStartupState;
    use openssl::asn1::Asn1Integer;
    use openssl::bn::{BigNum, MsbOption};
    use openssl::nid::Nid;
    use openssl::pkey::PKey;
    use openssl::rsa::Rsa;
    use openssl::x509::X509NameBuilder;

    #[test]
    fn failure_diagnostic_entry_names_are_archive_relative_only() {
        assert_eq!(safe_archive_entry_for_diagnostics("nested/file.bin"), Some("nested/file.bin"));
        assert_eq!(safe_archive_entry_for_diagnostics("../outside.bin"), None);
        assert_eq!(safe_archive_entry_for_diagnostics("/Users/example/private.bin"), None);
    }

    #[test]
    fn maps_all_user_facing_overwrite_policies_to_core_policies() {
        assert_eq!(map_overwrite_policy(OverwritePolicyDto::Ask), OverwritePolicy::Ask);
        assert_eq!(map_overwrite_policy(OverwritePolicyDto::Rename), OverwritePolicy::Rename);
        assert_eq!(map_overwrite_policy(OverwritePolicyDto::Replace), OverwritePolicy::Replace);
        assert_eq!(map_overwrite_policy(OverwritePolicyDto::Skip), OverwritePolicy::Skip);
    }

    #[test]
    fn split_archive_companions_match_only_the_same_volume_set_and_directory() {
        assert!(same_split_archive_volume_set("docs/backup.7z.001", "docs/backup.7z.002"));
        assert!(!same_split_archive_volume_set("docs/backup.7z.001", "other/backup.7z.002"));
        assert!(!same_split_archive_volume_set("docs/backup.7z.001", "docs/other.7z.002"));
        assert!(same_split_archive_volume_set("docs/backup.vol000.tzap", "docs/backup.vol001.tzap"));
        assert!(same_split_archive_volume_set("docs/backup.vol42.tzap", "docs/backup.vol43.tzap"));
        assert!(!same_split_archive_volume_set("docs/backup.vol000.tzap", "docs/other.vol001.tzap"));
        assert!(!is_split_archive_volume_path("docs/ordinary.zip"));
        assert!(is_split_archive_volume_path("docs/backup.7z.001"));
        assert!(is_split_archive_volume_path("docs/backup.vol000.tzap"));
        assert!(is_split_archive_volume_path("docs/backup.vol42.tzap"));
    }

    #[test]
    fn job_controls_are_scoped_to_the_matching_disposable_task_window() {
        assert!(ensure_task_job_owner("task-42", "42").is_ok());
        assert_eq!(ensure_task_job_owner("main", "42").expect_err("Main Window must not control a Job").code, constants::COMMAND_ERROR_INVALID_REQUEST,);
        assert!(ensure_task_job_owner("task-41", "42").is_err());
    }

    #[test]
    fn archive_verification_response_preserves_online_status_outcomes() {
        let before_renewal = archive_verification_response(
            TzapArchiveVerification::new(
                TzapArchiveSignatureCheck::Ok,
                TzapArchiveTrustCheck::ProductionRoot,
                TzapArchiveTimeCheck::ValidAtSigning,
                TzapArchiveStatusCheck::BeforeRevocation { revoked_at_unix_seconds: 123, reason: Some("supersession".to_owned()) },
                None,
                false,
            ),
            None,
        );
        assert_eq!(before_renewal.outcome, "signed_before_renewal");
        assert_eq!(before_renewal.status_check, "signed_before_renewal");
        assert_eq!(before_renewal.status_reason.as_deref(), Some("supersession"));

        let status = TzapStatusResponse {
            status: zmanager_core::trust::TzapCertificateStatus::Revoked,
            certificate_sha256: Some("sha256:certificate".to_owned()),
            issuer_certificate_sha256: Some("sha256:issuer".to_owned()),
            issuer_key_identifier: Some("key-id".to_owned()),
            serial_number: Some("01".to_owned()),
            not_before_unix_seconds: Some(1),
            not_after_unix_seconds: Some(2),
            this_update_unix_seconds: Some(100),
            next_update_unix_seconds: Some(200),
            revoked_at_unix_seconds: Some(150),
            revocation_reason: Some("renewed".to_owned()),
            revocation_category: Some("supersession".to_owned()),
            query: Default::default(),
        };
        let enriched = archive_verification_response(
            TzapArchiveVerification::new(
                TzapArchiveSignatureCheck::Ok,
                TzapArchiveTrustCheck::ProductionRoot,
                TzapArchiveTimeCheck::ValidAtSigning,
                TzapArchiveStatusCheck::FreshValid,
                None,
                false,
            ),
            Some(&status),
        );
        assert_eq!(enriched.status_this_update_unix_seconds, Some(100));
        assert_eq!(enriched.status_next_update_unix_seconds, Some(200));
        assert_eq!(enriched.status_revoked_at_unix_seconds, Some(150));
        assert_eq!(enriched.status_revocation_reason.as_deref(), Some("renewed"));
        assert_eq!(enriched.status_revocation_category.as_deref(), Some("supersession"));

        let unavailable = archive_verification_response(
            TzapArchiveVerification::new(
                TzapArchiveSignatureCheck::Ok,
                TzapArchiveTrustCheck::ProductionRoot,
                TzapArchiveTimeCheck::ValidAtSigning,
                TzapArchiveStatusCheck::Unavailable { reason: Some("network".to_owned()) },
                None,
                false,
            ),
            None,
        );
        assert_eq!(unavailable.outcome, "status_unavailable");
        assert_eq!(unavailable.status_reason.as_deref(), Some("network"));

        let offline = archive_verification_response(
            TzapArchiveVerification::new(
                TzapArchiveSignatureCheck::Ok,
                TzapArchiveTrustCheck::ProductionRoot,
                TzapArchiveTimeCheck::ValidAtSigning,
                TzapArchiveStatusCheck::Unavailable { reason: None },
                None,
                false,
            ),
            None,
        );
        assert_eq!(offline.outcome, "cryptographically_intact_offline");
        assert_eq!(offline.status_check, "status_unavailable");
    }

    #[test]
    fn hosted_status_base_url_is_allow_listed_by_environment() {
        match option_env!("ZMANAGER_TZAP_BUILD_ENV") {
            Some("staging") => {
                assert_eq!(hosted_status_base_url(None).unwrap(), crate::constants::TZAP_SERVER_BASE_URL);
                assert!(hosted_status_base_url(Some("local")).is_err());
            }
            Some("prod") => {
                assert_eq!(hosted_status_base_url(None).unwrap(), SIGN_TZAP_BASE_URL);
                assert!(hosted_status_base_url(Some("local")).is_err());
                assert!(hosted_status_base_url(Some("staging")).is_err());
            }
            _ => assert_eq!(hosted_status_base_url(None).unwrap(), SIGN_TZAP_BASE_URL),
        }
        if option_env!("ZMANAGER_TZAP_BUILD_ENV").is_none() {
            assert_eq!(hosted_status_base_url(Some("staging")).unwrap(), crate::constants::TZAP_SERVER_BASE_URL);
            assert_eq!(hosted_status_base_url(Some("local")).unwrap(), "http://localhost:8787");
        }
        assert!(hosted_status_base_url(Some("unknown")).is_err());
    }

    #[test]
    fn verify_tzap_certificate_defaults_to_offline_without_account_session() {
        let archive_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../zmanager/fixtures/archives/basic.tzap");
        assert!(archive_path.exists(), "shared TZAP fixture is required for the offline verification contract test");
        let result = verify_tzap_certificate(crate::dto::VerifyTzapCertificateRequest {
            archive_path: archive_path.to_string_lossy().into_owned(),
            validate_trust: false,
            trusted_ca_certificate_paths: Vec::new(),
            trusted_system_roots: false,
            include_official_tzap_root: false,
            check_current_status: false,
            environment: None,
        })
        .unwrap();
        assert_eq!(result.status_check, "status_unavailable");
        assert_ne!(result.status_reason.as_deref(), Some("network"));
    }

    use std::env;
    use std::ffi::OsString;
    use std::fs;
    use std::io::Error;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use zmanager_core::manifest::{ManifestEntry, ManifestFileType, PermissionSnapshot};

    #[test]
    fn create_plan_entry_dto_preserves_core_permission_mode() {
        let entry = ManifestEntry {
            archive_path: "bin/tool".to_string(),
            source_path: PathBuf::from("C:/work/bin/tool"),
            file_type: ManifestFileType::File,
            size: 42,
            modified: None,
            permissions: PermissionSnapshot { readonly: false, unix_mode: Some(0o755) },
            symlink_target: None,
        };

        let dto = create_plan_entry_to_dto(&entry, &mut crate::platform::IdentityCache::new());

        assert_eq!(dto.mode, Some(0o755));
    }

    #[test]
    fn create_plan_entry_dto_maps_symlink_target_to_link_target() {
        let entry = ManifestEntry {
            archive_path: "link.txt".to_string(),
            source_path: PathBuf::from("/tmp/link.txt"),
            file_type: ManifestFileType::Symlink,
            size: 0,
            modified: None,
            permissions: PermissionSnapshot { readonly: false, unix_mode: Some(0o777) },
            symlink_target: Some(PathBuf::from("target.txt")),
        };

        let dto = create_plan_entry_to_dto(&entry, &mut crate::platform::IdentityCache::new());

        assert_eq!(dto.link_target, Some("target.txt".to_string()));
        // Optional fields not yet populated remain None
        assert_eq!(dto.created, None);
        assert_eq!(dto.uid, None);
        assert_eq!(dto.owner, None);
    }

    #[test]
    fn create_plan_entry_dto_leaves_link_target_none_when_no_symlink_target() {
        let entry = ManifestEntry {
            archive_path: "regular.txt".to_string(),
            source_path: PathBuf::from("/tmp/regular.txt"),
            file_type: ManifestFileType::File,
            size: 100,
            modified: None,
            permissions: PermissionSnapshot { readonly: false, unix_mode: Some(0o644) },
            symlink_target: None,
        };

        let dto = create_plan_entry_to_dto(&entry, &mut crate::platform::IdentityCache::new());

        assert_eq!(dto.link_target, None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn create_plan_entry_dto_reports_exact_object_metadata_without_following_symlinks() {
        use std::os::unix::fs::symlink;

        let root = env::temp_dir().join(format!(
            "zmanager-source-columns-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let target = root.join("target.txt");
        let link = root.join("link.txt");
        fs::write(&target, b"target").unwrap();
        symlink("target.txt", &link).unwrap();
        assert!(std::process::Command::new("/usr/bin/chflags").arg("hidden").arg(&target).status().unwrap().success());

        let mut identity_cache = crate::platform::IdentityCache::new();
        let target_dto = create_plan_entry_to_dto(
            &ManifestEntry {
                archive_path: "target.txt".into(),
                source_path: target.clone(),
                file_type: ManifestFileType::File,
                size: 6,
                modified: None,
                permissions: PermissionSnapshot { readonly: false, unix_mode: Some(0o644) },
                symlink_target: None,
            },
            &mut identity_cache,
        );
        let link_dto = create_plan_entry_to_dto(
            &ManifestEntry {
                archive_path: "link.txt".into(),
                source_path: link,
                file_type: ManifestFileType::Symlink,
                size: 0,
                modified: None,
                permissions: PermissionSnapshot { readonly: false, unix_mode: Some(0o777) },
                symlink_target: Some(PathBuf::from("target.txt")),
            },
            &mut identity_cache,
        );

        assert!(target_dto.created.is_some());
        assert!(target_dto.accessed.is_some());
        assert!(target_dto.uid.is_some());
        assert!(target_dto.owner.is_some());
        assert!(target_dto.attributes.as_deref().unwrap_or_default().iter().any(|attribute| attribute.code == "hidden"));
        assert!(!link_dto.attributes.as_deref().unwrap_or_default().iter().any(|attribute| attribute.code == "hidden"));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn completion_fallback_marks_successful_job_terminal_without_core_completed_event() {
        let registry = JobRegistry::new();
        let (response, _) = registry.create_job(JobKindDto::TzapExtract);

        complete_job_if_needed(
            &registry,
            &response.job_id,
            JobKindDto::TzapExtract,
            JobTerminalSummaryDto { written_entries: 2, skipped_entries: None, partial: false, written_bytes: 42, warnings: Vec::new() },
        );

        let poll = registry.take_test_events(&response.job_id).expect("fallback-completed job should remain pollable");
        assert_eq!(poll.status, JobStatusDto::Completed);
        assert!(poll.can_dismiss);
        assert_eq!(poll.terminal_summary.expect("terminal summary should be retained").written_bytes, 42);
        assert!(
            poll.events
                .iter()
                .any(|event| { event.event_type == JobEventKindDto::Completed && event.total_bytes_processed == Some(42) && event.entries == Some(2) })
        );
    }

    #[test]
    fn completion_fallback_does_not_override_cancelled_job() {
        let registry = JobRegistry::new();
        let (response, _) = registry.create_job(JobKindDto::ZipExtract);
        registry.emit_direct_event(
            &response.job_id,
            JobEventDto {
                event_type: JobEventKindDto::Cancelled,
                job_kind: Some(JobKindDto::ZipExtract),
                phase: None,
                code: None,
                hint: None,
                severity: None,
                retryable: None,
                path: None,
                bytes: None,
                total_bytes: None,
                total_bytes_processed: None,
                entries: None,
                total_entries: None,
                message: Some("cancelled".to_string()),
            },
        );

        complete_job_if_needed(
            &registry,
            &response.job_id,
            JobKindDto::ZipExtract,
            JobTerminalSummaryDto { written_entries: 1, skipped_entries: None, partial: false, written_bytes: 12, warnings: Vec::new() },
        );

        let poll = registry.take_test_events(&response.job_id).expect("cancelled job should remain pollable");
        assert_eq!(poll.status, JobStatusDto::Cancelled);
        assert!(!poll.events.iter().any(|event| event.event_type == JobEventKindDto::Completed));
    }

    #[test]
    fn native_drag_items_expand_folders_to_regular_file_descendants() {
        let entries = vec![
            browser_entry("docs", zmanager_core::archive_browser::BrowserEntryKind::Directory),
            browser_entry("docs/a.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
            browser_entry("docs/nested/b.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
            browser_entry("other.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
        ];

        let items = native_drag_items_from_listing(&entries, &["docs".to_string()], 1, false, &[]).unwrap();

        assert_eq!(
            items.iter().map(|item| item.display_path.as_str()).collect::<Vec<_>>(),
            vec!["a.txt".to_string(), format!("nested{}b.txt", std::path::MAIN_SEPARATOR)]
        );
    }

    #[test]
    fn native_drag_items_keep_selected_directories_for_structural_drag_out() {
        let entries = vec![
            browser_entry("docs", zmanager_core::archive_browser::BrowserEntryKind::Directory),
            browser_entry("docs/empty", zmanager_core::archive_browser::BrowserEntryKind::Directory),
            browser_entry("docs/a.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
        ];

        let items = native_drag_items_from_listing(&entries, &["docs".to_string()], 0, false, &[]).unwrap();

        assert_eq!(
            items.iter().map(|item| (item.display_path.clone(), item.kind)).collect::<Vec<_>>(),
            vec![
                ("docs".to_string(), crate::platform::NativeFileDragItemKind::Directory),
                (format!("docs{}empty", std::path::MAIN_SEPARATOR), crate::platform::NativeFileDragItemKind::Directory),
                (format!("docs{}a.txt", std::path::MAIN_SEPARATOR), crate::platform::NativeFileDragItemKind::File),
            ],
        );
    }

    #[test]
    fn native_drag_items_expand_synthetic_folder_prefixes() {
        let entries = vec![
            browser_entry("folder/alpha.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
            browser_entry("folder/beta.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
            browser_entry("root.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
        ];

        let items = native_drag_items_from_listing(&entries, &["folder".to_string()], 0, false, &[]).unwrap();

        assert_eq!(
            items.iter().map(|item| item.display_path.as_str()).collect::<Vec<_>>(),
            vec![format!("folder{}alpha.txt", std::path::MAIN_SEPARATOR), format!("folder{}beta.txt", std::path::MAIN_SEPARATOR),]
        );
    }

    #[test]
    fn native_drag_items_expand_archive_wide_selection_and_apply_exclusions() {
        let entries = vec![
            browser_entry("docs/a.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
            browser_entry("docs/nested/b.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
            browser_entry("other.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
        ];

        let items =
            native_drag_items_from_listing(&entries, &[], 0, true, &["docs/nested".to_string()]).expect("archive-wide drag should prepare remaining files");

        assert_eq!(
            items.iter().map(|item| item.display_path.as_str()).collect::<Vec<_>>(),
            vec![format!("docs{}a.txt", std::path::MAIN_SEPARATOR), "other.txt".to_string(),],
        );
    }

    #[test]
    fn native_drag_items_reject_duplicate_display_paths_after_stripping() {
        let entries = vec![
            browser_entry("one/readme.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
            browser_entry("two/readme.txt", zmanager_core::archive_browser::BrowserEntryKind::File),
        ];

        let error = native_drag_items_from_listing(&entries, &["one/readme.txt".to_string(), "two/readme.txt".to_string()], 1, false, &[]).unwrap_err();

        assert_eq!(error.code, constants::COMMAND_ERROR_INVALID_REQUEST);
    }

    fn browser_entry(path: &str, kind: zmanager_core::archive_browser::BrowserEntryKind) -> zmanager_core::archive_browser::BrowserEntry {
        zmanager_core::archive_browser::BrowserEntry {
            path: path.to_string(),
            kind,
            size: Some(1),
            compressed_size: None,
            modified: Some("1700000000".to_string()),
            mode: Some(0o644),
            metadata_diagnostics: Vec::new(),
            encrypted: None,
            method: None,
            crc: None,
            comment: None,
            created: None,
            accessed: None,
            solid: None,
            link_target: None,
            attributes: None,
            uid: None,
            gid: None,
            owner: None,
            group: None,
        }
    }

    #[test]
    fn list_archive_rejects_empty_path() {
        let error = list_archive(crate::dto::ListArchiveRequest { archive_path: "".to_string(), password: None }).unwrap_err();

        assert_eq!(error.code, constants::COMMAND_ERROR_INVALID_REQUEST);
        assert!(!error.message.is_empty());
    }

    #[test]
    fn missing_archive_maps_not_found_or_io_error() {
        let missing = env::temp_dir().join(".zmanager-does-not-exist.zip");
        let error = list_archive(crate::dto::ListArchiveRequest { archive_path: missing.to_string_lossy().to_string(), password: None }).unwrap_err();

        assert!(error.code == constants::COMMAND_ERROR_NOT_FOUND || error.code == constants::COMMAND_ERROR_IO_ERROR);
    }

    #[test]
    fn mapping_does_not_leak_password_text() {
        let password = "super-secret-password";
        let missing = env::temp_dir().join(".zmanager-does-not-exist.zip");
        let error = list_archive(crate::dto::ListArchiveRequest { archive_path: missing.to_string_lossy().to_string(), password: Some(password.to_string()) })
            .unwrap_err();

        assert!(!error.message.contains(password));
        assert!(!error.hint.as_ref().is_some_and(|value| value.contains(password)));
    }

    #[test]
    fn mapping_password_required_is_distinct_from_invalid_password() {
        let password_required = crate::platform::archive_error::map_engine_error(zmanager_core::engine::ArchiveError::usable(
            zmanager_core::engine::ErrorKind::PasswordRequired,
            "Password required",
        ));
        let invalid_password = crate::platform::archive_error::map_engine_error(zmanager_core::engine::ArchiveError::usable(
            zmanager_core::engine::ErrorKind::WrongPassword,
            "Invalid password",
        ));

        assert_eq!(password_required.code, crate::constants::COMMAND_ERROR_PASSWORD_REQUIRED);
        assert_eq!(invalid_password.code, crate::constants::COMMAND_ERROR_INVALID_PASSWORD);
        assert_ne!(password_required.code, invalid_password.code);
    }

    #[test]
    fn mapping_safety_errors_to_unsafe_archive() {
        let safety_error = crate::platform::archive_error::map_engine_error(zmanager_core::engine::ArchiveError::usable(
            zmanager_core::engine::ErrorKind::SafetyViolation,
            "blocked",
        ));

        assert_eq!(safety_error.code, crate::constants::COMMAND_ERROR_UNSAFE_ARCHIVE);
    }

    #[test]
    fn quick_action_startup_state_command_exposes_only_window_disposition() {
        let state = QuickActionStartupState::from_args(["--quick-action", "open", "--path", "C:/tmp/one.zip"].into_iter().map(OsString::from));

        let response = quick_action_startup_state_internal(&state);

        assert!(response.launched_for_quick_action);
        assert!(response.error.is_none());
        assert_eq!(response.window_disposition, Some(crate::dto::QuickActionWindowDispositionDto::MainWindow),);
    }

    #[test]
    fn quick_action_startup_state_command_exposes_invalid_launch() {
        let state = QuickActionStartupState::from_args(["--quick-action", "extract-to-folder", "--path", "one.zip", "two.zip"].into_iter().map(OsString::from));

        let response = quick_action_startup_state_internal(&state);

        assert!(response.launched_for_quick_action);
        let error = response.error.expect("invalid launch should include an error");
        assert_eq!(error.code, constants::COMMAND_ERROR_INVALID_REQUEST);
        assert_eq!(error.message, "extract-to-folder requires exactly one archive path");
    }

    #[test]
    fn normalize_non_empty_paths_preserves_literal_whitespace() {
        let normalized = normalize_non_empty_paths(&["/tmp/source ".to_owned(), " ".to_owned(), "".to_owned()]).unwrap();
        assert_eq!(normalized, [PathBuf::from("/tmp/source "), PathBuf::from(" ")]);
        assert!(normalize_non_empty_paths(&[String::new()]).is_err());
    }

    #[test]
    fn detect_archive_format_is_case_insensitive_and_handles_windows_drive() {
        use zmanager_core::archive_format::{ArchiveFormatKind, detect_archive_format};
        assert_eq!(detect_archive_format(r"C:\\Users\\me\\archive.ZIP"), ArchiveFormatKind::Zip);
        assert_eq!(detect_archive_format(r"D:\\archives\\report.TAR.ZST"), ArchiveFormatKind::TarZst);
        assert_eq!(detect_archive_format(r"\\\\server\\share\\bundle.TZAP"), ArchiveFormatKind::Tzap);
    }

    #[test]
    fn detect_archive_format_supports_tar_zst_double_extension_and_plain_tar() {
        use zmanager_core::archive_format::{ArchiveFormatKind, detect_archive_format};
        assert_eq!(detect_archive_format("/tmp/archive.tar.zst"), ArchiveFormatKind::TarZst);
        assert_eq!(detect_archive_format("/tmp/archive.tar"), ArchiveFormatKind::Tar);
    }

    #[test]
    fn ensure_non_empty_path_preserves_whitespace_and_rejects_empty_paths() {
        let path = "/tmp/ archive.zip ".to_owned();
        assert_eq!(ensure_non_empty_path(path.clone(), "archivePath").unwrap(), path);
        assert!(ensure_non_empty_path(String::new(), "archivePath").is_err());
    }

    #[test]
    fn normalize_non_empty_paths_accepts_windows_and_long_paths() {
        let very_long_leaf = format!("{}{}", "nested/", "a".repeat(1024),);
        let win_like = format!("C:\\tmp\\{very_long_leaf}.zip");

        let normalized =
            normalize_non_empty_paths(&[r"C:\tmp\my archive.zip".to_string(), win_like.clone()]).expect("windows-like and long-like paths should normalize");

        assert_eq!(normalized[0].to_string_lossy(), "C:\\tmp\\my archive.zip");
        assert_eq!(normalized[1].to_string_lossy(), win_like);
        assert_eq!(normalized.len(), 2);
    }

    #[test]
    fn map_io_error_preserves_retryability_for_non_retryable_cases() {
        let denied = map_io_error("C:/restricted/path".to_string(), Error::new(io::ErrorKind::PermissionDenied, "forbidden"));
        assert_eq!(denied.code, constants::COMMAND_ERROR_IO_ERROR);
        assert!(!denied.retryable);
    }

    #[test]
    fn detect_archive_format_handles_windows_backslashes_and_collision_cases() {
        use zmanager_core::archive_format::{ArchiveFormatKind, detect_archive_format};
        assert_eq!(detect_archive_format(r"C:\temp\ARCHIVE.ZIp"), ArchiveFormatKind::Zip);
        assert_eq!(detect_archive_format(r"D:\\WORK\\report.TAR.ZST"), ArchiveFormatKind::TarZst);
    }

    #[test]
    fn detect_archive_format_recognizes_aar() {
        use zmanager_core::archive_format::{ArchiveFormatKind, detect_archive_format};
        assert_eq!(detect_archive_format("test.aar"), ArchiveFormatKind::AppleArchive);
    }

    #[test]
    fn detect_archive_format_recognizes_aea() {
        use zmanager_core::archive_format::{ArchiveFormatKind, detect_archive_format};
        assert_eq!(detect_archive_format("test.aea"), ArchiveFormatKind::AppleArchive);
    }

    #[test]
    fn detect_archive_format_maps_registry_kinds_explicitly() {
        use zmanager_core::archive_format::{ArchiveFormatKind, detect_archive_format};
        assert_eq!(detect_archive_format("comic.cbz"), ArchiveFormatKind::Zip);
        assert_eq!(detect_archive_format("book.epub"), ArchiveFormatKind::Zip);
        assert_eq!(detect_archive_format("archive.cb7"), ArchiveFormatKind::SevenZ);
        assert_eq!(detect_archive_format("comic.cbr"), ArchiveFormatKind::Rar);
        assert_eq!(detect_archive_format("archive.cbt"), ArchiveFormatKind::Tar);
        assert_eq!(detect_archive_format("archive.tbz"), ArchiveFormatKind::TarBz2);
        assert_eq!(detect_archive_format("archive.tlzma"), ArchiveFormatKind::TarLzma);
        assert_eq!(detect_archive_format("image.iso"), ArchiveFormatKind::Iso);
        assert_eq!(detect_archive_format("installer.dmg"), ArchiveFormatKind::Dmg);
        assert_eq!(detect_archive_format("archive.7z.001"), ArchiveFormatKind::SevenZ);
        assert_eq!(detect_archive_format("bundle.vol000.tzap"), ArchiveFormatKind::Tzap);
        assert_eq!(detect_archive_format("archive.z01"), ArchiveFormatKind::SplitZip);
    }

    #[test]
    fn apple_archive_format_serializes_correctly() {
        let format = crate::dto::ArchiveFormatDto::AppleArchive;
        let json = serde_json::to_string(&format).unwrap();
        assert_eq!(json, "\"appleArchive\"");
    }

    fn create_temp_workspace(name: &str) -> PathBuf {
        let now_nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let base = env::temp_dir().join(format!("zmanager-command-{name}-{now_nanos}"));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).expect("temporary workspace should be created");
        base
    }

    fn write_test_p12(identity_path: &Path, certificate_path: &Path) {
        let key = PKey::from_rsa(Rsa::generate(2048).expect("test key should generate")).expect("test key should parse");
        let mut name = X509NameBuilder::new().expect("test subject should build");
        name.append_entry_by_nid(Nid::COMMONNAME, "Desktop Test Signer").expect("test subject should contain a common name");
        let name = name.build();
        let mut serial = BigNum::new().expect("test serial should build");
        serial.rand(64, MsbOption::MAYBE_ZERO, false).expect("test serial should generate");
        let serial = Asn1Integer::from_bn(&serial).expect("test serial should encode");
        let mut certificate = X509::builder().expect("test certificate should build");
        certificate.set_version(2).expect("version should set");
        certificate.set_serial_number(&serial).expect("serial should set");
        certificate.set_subject_name(&name).expect("subject should set");
        certificate.set_issuer_name(&name).expect("issuer should set");
        certificate.set_pubkey(&key).expect("public key should set");
        let not_before = Asn1Time::days_from_now(0).expect("start should build");
        let not_after = Asn1Time::days_from_now(365).expect("end should build");
        certificate
            .set_not_before(not_before.as_ref())
            .and_then(|_| certificate.set_not_after(not_after.as_ref()))
            .and_then(|_| certificate.sign(&key, MessageDigest::sha256()))
            .expect("test certificate should sign");
        let certificate = certificate.build();
        let mut identity = Pkcs12::builder();
        identity.name("Desktop Test Signer");
        identity.pkey(&key);
        identity.cert(&certificate);
        let identity = identity.build2("identity-secret").expect("test identity should build");
        fs::write(identity_path, identity.to_der().expect("identity should encode")).expect("identity should write");
        fs::write(certificate_path, certificate.to_pem().expect("certificate should encode")).expect("certificate should write");
    }

    #[test]
    fn validate_tzap_signing_identity_checks_the_private_key_match() {
        let workspace = create_temp_workspace("validate-tzap-identity");
        let identity_path = workspace.join("signer.p12");
        let certificate_path = workspace.join("signer.crt");
        write_test_p12(&identity_path, &certificate_path);

        let validation = validate_tzap_signing_identity(crate::dto::ValidateTzapSigningIdentityRequest {
            identity_path: identity_path.to_string_lossy().into_owned(),
            password: Some("identity-secret".to_owned()),
        })
        .expect("identity validation should succeed");
        assert_eq!(validation.subject, "Desktop Test Signer");
        assert_eq!(validation.chain_certificate_count, 0);
        assert_eq!(validation.warnings.len(), 1);
        assert!(!validation.certificate_sha256.is_empty());
        let _ = fs::remove_dir_all(workspace);
    }

    fn wait_for_job_terminal(registry: &crate::job_registry::JobRegistry, job_id: &str) -> (TestJobEventsSnapshot, Vec<JobEventDto>) {
        let mut all_events = Vec::new();

        for _ in 0..400 {
            let poll = registry.take_test_events(job_id).expect("job should stay available while waiting for terminal state");
            all_events.extend_from_slice(&poll.events);
            if poll.status.is_terminal() {
                return (poll, all_events);
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        panic!("timed out while waiting for job to complete");
    }

    const CREATE_RENAME_TEST_WORKSPACE: &str = "ZMANAGER_CREATE_RENAME_TEST_WORKSPACE";

    #[test]
    fn start_create_renames_past_a_destination_reserved_by_another_process() {
        let workspace = create_temp_workspace("concurrent-reservation");
        fs::write(workspace.join("input.txt"), "source").unwrap();
        let destination = workspace.join("backup.tar.gz");
        let reservation = destination_reservation::try_reserve(&destination).unwrap();
        let child_temp = workspace.join("child-temp");
        fs::create_dir(&child_temp).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "commands::tests::start_create_rename_process_probe", "--nocapture"])
            .env(CREATE_RENAME_TEST_WORKSPACE, &workspace)
            .env("TMPDIR", &child_temp)
            .env("TEMP", &child_temp)
            .env("TMP", &child_temp)
            .output()
            .unwrap();

        let original_exists = destination.exists();
        let renamed_exists = workspace.join("backup 2.tar.gz").is_file();
        drop(reservation);
        fs::remove_dir_all(workspace).unwrap();
        assert!(output.status.success(), "child failed: {}", String::from_utf8_lossy(&output.stdout));
        assert!(!original_exists);
        assert!(renamed_exists);
    }

    #[test]
    fn start_create_rename_process_probe() {
        let Some(workspace) = std::env::var_os(CREATE_RENAME_TEST_WORKSPACE).map(PathBuf::from) else {
            return;
        };
        let request: StartCreateRequest = serde_json::from_value(serde_json::json!({
            "sources": [workspace.join("input.txt")],
            "destinationPath": workspace.join("backup.tar.gz"),
            "format": "tarGz",
            "cleanSource": false,
            "replaceExisting": false,
            "preserveMetadata": false
        }))
        .unwrap();
        let registry = JobRegistry::new();
        let created = start_create_internal(request, &registry).unwrap();
        let (result, events) = wait_for_job_terminal(&registry, &created.job_id);
        assert_eq!(result.status, JobStatusDto::Completed, "{events:?}");
    }

    #[test]
    fn recovery_smoke_create_open_test_extract_zip_end_to_end() {
        let workspace = create_temp_workspace("recovery-smoke");
        let source = workspace.join(" source");
        let nested = source.join("nested");
        let destination_archive = workspace.join("created.zip");
        let extract_destination = workspace.join("extracted");
        fs::create_dir_all(&nested).expect("nested fixture directory should exist");
        fs::create_dir_all(&extract_destination).expect("extract destination should exist");
        fs::write(source.join("hello.txt"), b"hello smoke").expect("hello fixture should write");
        fs::write(nested.join("readme.md"), b"# smoke").expect("nested fixture should write");

        let registry = crate::job_registry::JobRegistry::new();
        let create_job = start_create_internal(
            StartCreateRequest {
                sources: vec![source.to_string_lossy().to_string()],
                destination_path: destination_archive.to_string_lossy().to_string(),
                format: crate::dto::ArchiveFormatDto::Zip,
                clean_source: false,
                exclude_names: None,
                exclude_archive_paths: None,
                include_archive_paths: None,
                respect_gitignore: false,
                follow_symlinks: false,
                replace_existing: true,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                password: None,
                compression_level: None,
                volume_size: None,
                volume_count: None,
                tzap_recovery_percentage: None,
                tzap_volume_loss_tolerance: None,
                zip_compression: None,
                seven_z_solid: None,
                seven_z_threads: None,
                seven_z_chunk_size: None,
                seven_z_encrypt_file_names: None,
                tzap_certificates: None,
                tzap_bootstrap_sidecar: None,
                preserve_metadata: false,
            },
            &registry,
        )
        .expect("smoke create should start");

        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_poll.status, JobStatusDto::Completed);
        assert!(destination_archive.is_file(), "smoke archive should be written");

        let listing = list_archive(crate::dto::ListArchiveRequest { archive_path: destination_archive.to_string_lossy().to_string(), password: None })
            .expect("smoke archive should list");
        let listed_paths = listing.entries.iter().map(|entry| entry.path.as_str()).collect::<Vec<_>>();
        assert!(listed_paths.contains(&" source/hello.txt"));
        assert!(listed_paths.contains(&" source/nested/readme.md"));

        let test_job = start_test_archive_internal(
            TestArchiveRequest { archive_path: destination_archive.to_string_lossy().to_string(), entry_paths: None, password: None },
            &registry,
        )
        .expect("smoke test archive should start");
        let (test_poll, _) = wait_for_job_terminal(&registry, &test_job.job_id);
        assert_eq!(test_poll.status, JobStatusDto::Completed);

        let extract_job = start_extract_internal(
            StartExtractRequest {
                archive_path: destination_archive.to_string_lossy().to_string(),
                destination_path: extract_destination.to_string_lossy().to_string(),
                password: None,
                recipient_key_id: None,
                overwrite: OverwritePolicyDto::Replace,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                entry_paths: None,
                select_all: false,
                excluded_entry_paths: Vec::new(),
                strip_components: 0,
                flatten_paths: false,
                deduplicate_root: false,
                tzap_restore_policy: TzapRestorePolicyDto::Portable,
                tzap_allow_degraded: false,
                ignore_symlinks: false,
                locale: None,
            },
            &registry,
        )
        .expect("smoke extract should start");
        let (extract_poll, _) = wait_for_job_terminal(&registry, &extract_job.job_id);
        assert_eq!(extract_poll.status, JobStatusDto::Completed);
        assert_eq!(fs::read_to_string(extract_destination.join(" source").join("hello.txt")).expect("extracted hello should be readable"), "hello smoke");
        assert_eq!(
            fs::read_to_string(extract_destination.join(" source").join("nested").join("readme.md"),).expect("extracted nested file should be readable"),
            "# smoke"
        );

        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn whole_archive_extract_returns_the_queued_job_before_worker_enumeration() {
        let workspace = create_temp_workspace("extract-registration-boundary");
        let source = workspace.join("source");
        let destination_archive = workspace.join("created.zip");
        fs::create_dir_all(&source).expect("fixture source should exist");
        fs::write(source.join("payload.txt"), b"payload").expect("fixture payload should write");

        let registry = JobRegistry::new();
        let create_job = start_create_internal(
            StartCreateRequest {
                sources: vec![source.to_string_lossy().to_string()],
                destination_path: destination_archive.to_string_lossy().to_string(),
                format: crate::dto::ArchiveFormatDto::Zip,
                clean_source: false,
                exclude_names: None,
                exclude_archive_paths: None,
                include_archive_paths: None,
                respect_gitignore: false,
                follow_symlinks: false,
                replace_existing: true,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                password: None,
                compression_level: None,
                volume_size: None,
                volume_count: None,
                tzap_recovery_percentage: None,
                tzap_volume_loss_tolerance: None,
                zip_compression: None,
                seven_z_solid: None,
                seven_z_threads: None,
                seven_z_chunk_size: None,
                seven_z_encrypt_file_names: None,
                tzap_certificates: None,
                tzap_bootstrap_sidecar: None,
                preserve_metadata: false,
            },
            &registry,
        )
        .expect("fixture archive creation should start");
        let (create_snapshot, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_snapshot.status, JobStatusDto::Completed);

        let extract_job = start_extract_internal_with_spawner(
            StartExtractRequest {
                archive_path: destination_archive.to_string_lossy().to_string(),
                destination_path: workspace.join("out").to_string_lossy().to_string(),
                password: None,
                recipient_key_id: None,
                overwrite: OverwritePolicyDto::Replace,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                entry_paths: None,
                select_all: false,
                excluded_entry_paths: Vec::new(),
                strip_components: 0,
                flatten_paths: false,
                deduplicate_root: false,
                tzap_restore_policy: TzapRestorePolicyDto::Portable,
                tzap_allow_degraded: false,
                ignore_symlinks: false,
                locale: None,
            },
            &registry,
            |_worker| {},
        )
        .expect("extract job should be registered before its worker runs");

        let snapshot = registry.current_job_snapshot(&extract_job.job_id).expect("registered extract job should have a retained snapshot");
        assert_eq!(snapshot.status, JobStatusDto::Queued);
        assert_eq!(snapshot.progress_facts.total_entries, None);
        assert_eq!(snapshot.progress_facts.total_bytes, None);
        let _ = fs::remove_dir_all(workspace);
    }

    #[test]
    fn recovery_smoke_password_required_invalid_and_valid_zip_flow() {
        let workspace = create_temp_workspace("recovery-password-smoke");
        let source = workspace.join("source");
        let destination_archive = workspace.join("protected.zip");
        fs::create_dir_all(&source).expect("password smoke source should exist");
        fs::write(source.join("secret.txt"), b"protected smoke").expect("password smoke fixture should write");

        let registry = crate::job_registry::JobRegistry::new();
        let create_job = start_create_internal(
            StartCreateRequest {
                sources: vec![source.to_string_lossy().to_string()],
                destination_path: destination_archive.to_string_lossy().to_string(),
                format: crate::dto::ArchiveFormatDto::Zip,
                clean_source: false,
                exclude_names: None,
                exclude_archive_paths: None,
                include_archive_paths: None,
                respect_gitignore: false,
                follow_symlinks: false,
                replace_existing: true,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                password: Some(" smoke-secret ".to_string()),
                compression_level: None,
                volume_size: None,
                volume_count: None,
                tzap_recovery_percentage: None,
                tzap_volume_loss_tolerance: None,
                zip_compression: None,
                seven_z_solid: None,
                seven_z_threads: None,
                seven_z_chunk_size: None,
                seven_z_encrypt_file_names: None,
                tzap_certificates: None,
                tzap_bootstrap_sidecar: None,
                preserve_metadata: false,
            },
            &registry,
        )
        .expect("password smoke create should start");

        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_poll.status, JobStatusDto::Completed);

        let listing = list_archive(crate::dto::ListArchiveRequest {
            archive_path: destination_archive.to_string_lossy().to_string(),
            password: Some(" smoke-secret ".to_string()),
        })
        .expect("valid password should list protected archive");

        assert!(listing.entries.iter().any(|entry| entry.path == "source/secret.txt"), "protected smoke archive should list expected file",);

        let missing_password_job = start_extract_internal(
            StartExtractRequest {
                archive_path: destination_archive.to_string_lossy().to_string(),
                destination_path: workspace.join("missing-password").to_string_lossy().to_string(),
                password: None,
                recipient_key_id: None,
                overwrite: OverwritePolicyDto::Replace,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                entry_paths: None,
                select_all: false,
                excluded_entry_paths: Vec::new(),
                strip_components: 0,
                flatten_paths: false,
                deduplicate_root: false,
                tzap_restore_policy: TzapRestorePolicyDto::Portable,
                tzap_allow_degraded: false,
                ignore_symlinks: false,
                locale: None,
            },
            &registry,
        )
        .expect("missing-password extract should start");
        let (missing_password_poll, missing_password_events) = wait_for_job_terminal(&registry, &missing_password_job.job_id);
        assert_eq!(missing_password_poll.status, JobStatusDto::Failed);
        assert!(
            missing_password_events.iter().any(|event| event.code == Some(constants::COMMAND_ERROR_PASSWORD_REQUIRED)),
            "missing password extract should fail with password_required",
        );

        let invalid_password_job = start_extract_internal(
            StartExtractRequest {
                archive_path: destination_archive.to_string_lossy().to_string(),
                destination_path: workspace.join("invalid-password").to_string_lossy().to_string(),
                password: Some("smoke-secret".to_string()),
                recipient_key_id: None,
                overwrite: OverwritePolicyDto::Replace,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                entry_paths: None,
                select_all: false,
                excluded_entry_paths: Vec::new(),
                strip_components: 0,
                flatten_paths: false,
                deduplicate_root: false,
                tzap_restore_policy: TzapRestorePolicyDto::Portable,
                tzap_allow_degraded: false,
                ignore_symlinks: false,
                locale: None,
            },
            &registry,
        )
        .expect("invalid-password extract should start");
        let (invalid_password_poll, invalid_password_events) = wait_for_job_terminal(&registry, &invalid_password_job.job_id);
        assert_eq!(invalid_password_poll.status, JobStatusDto::Failed);
        assert!(
            invalid_password_events.iter().any(|event| event.code == Some(constants::COMMAND_ERROR_INVALID_PASSWORD)),
            "invalid password extract should fail with invalid_password",
        );
        assert!(
            invalid_password_events.iter().filter_map(|event| event.message.as_deref()).all(|message| !message.contains("smoke-secret")),
            "invalid password diagnostics must not leak the attempted password",
        );

        let valid_extract_destination = workspace.join("valid-password");
        fs::create_dir_all(&valid_extract_destination).expect("valid password destination should exist");
        let valid_password_job = start_extract_internal(
            StartExtractRequest {
                archive_path: destination_archive.to_string_lossy().to_string(),
                destination_path: valid_extract_destination.to_string_lossy().to_string(),
                password: Some(" smoke-secret ".to_string()),
                recipient_key_id: None,
                overwrite: OverwritePolicyDto::Replace,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                entry_paths: None,
                select_all: false,
                excluded_entry_paths: Vec::new(),
                strip_components: 0,
                flatten_paths: false,
                deduplicate_root: false,
                tzap_restore_policy: TzapRestorePolicyDto::Portable,
                tzap_allow_degraded: false,
                ignore_symlinks: false,
                locale: None,
            },
            &registry,
        )
        .expect("valid-password extract should start");
        let (valid_password_poll, valid_password_events) = wait_for_job_terminal(&registry, &valid_password_job.job_id);
        assert_eq!(valid_password_poll.status, JobStatusDto::Completed);
        assert!(
            valid_password_events.iter().filter_map(|event| event.message.as_deref()).all(|message| !message.contains("smoke-secret")),
            "valid password diagnostics must not leak the password",
        );
        assert_eq!(
            fs::read_to_string(valid_extract_destination.join("source").join("secret.txt")).expect("valid password extraction should write protected file"),
            "protected smoke",
        );

        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_create_job_reaches_terminal_and_writes_archive() {
        let workspace = create_temp_workspace("start-create");
        let sources = workspace.join("sources");
        let destination = workspace.join("created.zip");
        fs::create_dir_all(&sources).expect("source directory should exist");

        fs::write(sources.join("hello.txt"), b"hello from create").expect("fixture file should write");
        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let create_job = start_create_internal(create_request, &registry).expect("create command should start a job");
        let (create_poll, mut create_events) = wait_for_job_terminal(&registry, &create_job.job_id);

        create_events.extend_from_slice(&create_poll.events);

        assert_eq!(create_poll.status, JobStatusDto::Completed);
        assert_eq!(create_poll.kind, JobKindDto::ZipCreate);
        assert!(create_events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Started)), "create lifecycle should emit a started event",);
        assert!(create_events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Completed)), "create lifecycle should emit a completed event",);
        assert!(create_poll.terminal_summary.is_some());
        assert!(destination.is_file());
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn create_worker_panic_is_published_as_terminal_failure() {
        let workspace = create_temp_workspace("start-create-worker-panic");
        let source = workspace.join("source.txt");
        let destination = workspace.join("created.zip");
        fs::write(&source, b"panic boundary").expect("fixture file should write");
        let registry = crate::job_registry::JobRegistry::new();
        let job = start_create_internal_with_resolver(
            StartCreateRequest {
                sources: vec![source.to_string_lossy().into_owned()],
                destination_path: destination.to_string_lossy().into_owned(),
                format: crate::dto::ArchiveFormatDto::Zip,
                clean_source: false,
                exclude_names: None,
                exclude_archive_paths: None,
                include_archive_paths: None,
                respect_gitignore: false,
                follow_symlinks: false,
                replace_existing: true,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                password: None,
                compression_level: None,
                volume_size: None,
                volume_count: None,
                tzap_recovery_percentage: None,
                tzap_volume_loss_tolerance: None,
                zip_compression: None,
                seven_z_solid: None,
                seven_z_threads: None,
                seven_z_chunk_size: None,
                seven_z_encrypt_file_names: None,
                tzap_certificates: None,
                tzap_bootstrap_sidecar: None,
                preserve_metadata: false,
            },
            &registry,
            None,
            || panic!("test worker panic"),
        )
        .expect("create command should accept the job before worker execution");

        let (poll, events) = wait_for_job_terminal(&registry, &job.job_id);
        assert_eq!(poll.status, JobStatusDto::Failed);
        assert!(events.iter().any(|event| event.code == Some("archive_worker_panicked")));
        assert!(events.iter().filter_map(|event| event.message.as_deref()).any(|message| message.contains("test worker panic")));
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn start_create_returns_job_before_tzap_inputs_are_resolved() {
        let workspace = create_temp_workspace("start-create-deferred-tzap-resolution");
        let sources = workspace.join("sources");
        let destination = workspace.join("created.tzap");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::write(sources.join("hello.txt"), b"hello from create").expect("fixture file should write");
        let registry = crate::job_registry::JobRegistry::new();
        let (resolution_started_tx, resolution_started_rx) = mpsc::channel();
        let (release_resolution_tx, release_resolution_rx) = mpsc::channel();
        let request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Tzap,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };

        let started_at = std::time::Instant::now();
        let job = start_create_internal_with_resolver(request, &registry, None, move || {
            resolution_started_tx.send(()).expect("resolution probe receiver should remain open");
            release_resolution_rx.recv().expect("resolution release should arrive");
            Ok(None)
        })
        .expect("create command should accept the job before resolution");

        assert!(started_at.elapsed() < Duration::from_secs(1), "start_create should not wait for secure-store resolution");
        resolution_started_rx.recv_timeout(Duration::from_secs(1)).expect("worker should begin TZAP input resolution");
        release_resolution_tx.send(()).expect("worker should still be resolving inputs");

        let (poll, _) = wait_for_job_terminal(&registry, &job.job_id);
        assert_eq!(poll.status, JobStatusDto::Completed);
        assert!(destination.is_file());
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_create_renames_existing_destination_when_requested() {
        let workspace = create_temp_workspace("start-create-rename-destination");
        let sources = workspace.join("docs");
        let destination = workspace.join("docs.tzap");
        let renamed_destination = workspace.join("docs 2.tzap");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::write(sources.join("README.md"), b"# docs").expect("fixture file should write");
        fs::write(&destination, b"existing archive should stay untouched").expect("existing destination should write");
        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Tzap,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: false,
            destination_collision_strategy: DestinationCollisionStrategyDto::Rename,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let create_job = start_create_internal(create_request, &registry).expect("create command should start a renamed-destination job");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);

        assert_eq!(create_poll.status, JobStatusDto::Completed);
        assert_eq!(fs::read(&destination).expect("original destination should remain readable"), b"existing archive should stay untouched");
        assert!(renamed_destination.is_file(), "renamed archive destination should be written");
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_tzap_create_job_reaches_terminal_and_writes_archive() {
        let workspace = create_temp_workspace("start-create-tzap");
        let sources = workspace.join("sources");
        let destination = workspace.join("created.tzap");
        fs::create_dir_all(&sources).expect("source directory should exist");

        let first_payload = vec![b'a'; 256 * 1024];
        let second_payload = vec![b'b'; 256 * 1024];
        fs::write(sources.join("one.bin"), &first_payload).expect("first fixture should write");
        fs::write(sources.join("two.bin"), &second_payload).expect("second fixture should write");
        let source_total_bytes = (first_payload.len() + second_payload.len()) as u64;
        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Tzap,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: true,
        };
        let create_job = start_create_internal(create_request, &registry).expect("create command should start a job");
        let (create_poll, mut create_events) = wait_for_job_terminal(&registry, &create_job.job_id);

        create_events.extend_from_slice(&create_poll.events);

        assert_eq!(create_poll.status, JobStatusDto::Completed);
        assert_eq!(create_poll.kind, JobKindDto::TzapCreate);
        assert!(create_events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Started)), "create lifecycle should emit a started event",);
        assert!(create_events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Completed)), "create lifecycle should emit a completed event",);
        assert!(destination.is_file());
        let finished_event = create_events
            .iter()
            .find(|event| matches!(event.event_type, JobEventKindDto::BytesProcessed) && event.entries.unwrap_or_default() > 0)
            .expect("tzap create should aggregate finished entries for file counts");
        assert!(finished_event.entries.unwrap_or_default() > 0);
        let summary = create_poll.terminal_summary.as_ref().expect("tzap create should return a terminal summary");
        let listing = list_archive(crate::dto::ListArchiveRequest { archive_path: destination.to_string_lossy().to_string(), password: None })
            .expect("created TZAP archive should expose entry metadata");
        println!("summary.written_entries = {}, listing.entries = {:?}", summary.written_entries, listing.entries);
        assert_eq!(summary.written_entries, 3);
        assert_eq!(listing.entries.len(), 3);
        assert!(listing.entries.iter().all(|entry| entry.mode.is_some()));
        assert!(listing.entries.iter().all(|entry| entry.modified.is_some()));
        assert_ne!(summary.written_bytes, source_total_bytes);
        assert!(listing.entries.iter().all(|entry| entry.metadata_diagnostics.is_empty()));
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_tzap_create_accepts_explicit_zero_recovery_fast_path() {
        let workspace = create_temp_workspace("start-create-tzap-zero-recovery");
        let sources = workspace.join("sources");
        let destination = workspace.join("created.tzap");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::write(sources.join("one.bin"), vec![b'a'; 16 * 1024]).expect("fixture should write");

        let registry = crate::job_registry::JobRegistry::new();
        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Tzap,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: Some(0),
            volume_count: None,
            tzap_recovery_percentage: Some(0),
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };

        let create_job = start_create_internal(create_request, &registry).expect("zero-recovery create command should start a job");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);

        assert_eq!(create_poll.status, JobStatusDto::Completed);
        assert!(destination.is_file());
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_tzap_create_passes_exact_volume_count() {
        let workspace = create_temp_workspace("start-create-tzap-volume-count");
        let sources = workspace.join("sources");
        let destination = workspace.join("created.tzap");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::write(sources.join("one.bin"), vec![b'a'; 512 * 1024]).expect("fixture should write");

        let registry = crate::job_registry::JobRegistry::new();
        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Tzap,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: Some(1),
            volume_size: None,
            volume_count: Some(3),
            tzap_recovery_percentage: Some(0),
            tzap_volume_loss_tolerance: Some(0),
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };

        let create_job = start_create_internal(create_request, &registry).expect("exact-count create should start a job");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);

        assert_eq!(create_poll.status, JobStatusDto::Completed);
        for index in 0..3 {
            assert!(workspace.join(format!("created.vol{index:03}.tzap")).is_file(), "volume {index} should exist");
        }
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_create_rejects_zero_volume_count() {
        let workspace = create_temp_workspace("start-create-zero-volume-count");
        let sources = workspace.join("sources");
        let destination = workspace.join("created.tzap");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::write(sources.join("one.txt"), b"one").expect("fixture should write");

        let result = start_create_internal(
            StartCreateRequest {
                sources: vec![sources.to_string_lossy().to_string()],
                destination_path: destination.to_string_lossy().to_string(),
                format: crate::dto::ArchiveFormatDto::Tzap,
                clean_source: false,
                exclude_names: None,
                exclude_archive_paths: None,
                include_archive_paths: None,
                respect_gitignore: false,
                follow_symlinks: false,
                replace_existing: false,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                password: None,
                compression_level: None,
                volume_size: None,
                volume_count: Some(0),
                tzap_recovery_percentage: None,
                tzap_volume_loss_tolerance: None,
                zip_compression: None,
                seven_z_solid: None,
                seven_z_threads: None,
                seven_z_chunk_size: None,
                seven_z_encrypt_file_names: None,
                tzap_certificates: None,
                tzap_bootstrap_sidecar: None,
                preserve_metadata: false,
            },
            &crate::job_registry::JobRegistry::new(),
        );

        let error = result.expect_err("zero volume count must be rejected");
        assert_eq!(error.code, "invalid_request");
        assert!(error.message.contains("volumeCount"));
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_create_rejects_single_volume_count() {
        let workspace = create_temp_workspace("start-create-single-volume-count");
        let sources = workspace.join("sources");
        let destination = workspace.join("created.tzap");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::write(sources.join("one.txt"), b"one").expect("fixture should write");

        let result = start_create_internal(
            StartCreateRequest {
                sources: vec![sources.to_string_lossy().to_string()],
                destination_path: destination.to_string_lossy().to_string(),
                format: crate::dto::ArchiveFormatDto::Tzap,
                clean_source: false,
                exclude_names: None,
                exclude_archive_paths: None,
                include_archive_paths: None,
                respect_gitignore: false,
                follow_symlinks: false,
                replace_existing: false,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                password: None,
                compression_level: None,
                volume_size: None,
                volume_count: Some(1),
                tzap_recovery_percentage: None,
                tzap_volume_loss_tolerance: None,
                zip_compression: None,
                seven_z_solid: None,
                seven_z_threads: None,
                seven_z_chunk_size: None,
                seven_z_encrypt_file_names: None,
                tzap_certificates: None,
                tzap_bootstrap_sidecar: None,
                preserve_metadata: false,
            },
            &crate::job_registry::JobRegistry::new(),
        );

        let error = result.expect_err("a one-volume exact count must be rejected");
        assert_eq!(error.code, "invalid_request");
        assert!(error.message.contains("at least 2"));
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_create_rejects_tzap_tolerance_for_non_tzap_archive() {
        let workspace = create_temp_workspace("start-create-non-tzap-tolerance");
        let sources = workspace.join("sources");
        let destination = workspace.join("created.zip");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::write(sources.join("one.txt"), b"one").expect("fixture should write");

        let result = start_create_internal(
            StartCreateRequest {
                sources: vec![sources.to_string_lossy().to_string()],
                destination_path: destination.to_string_lossy().to_string(),
                format: crate::dto::ArchiveFormatDto::Zip,
                clean_source: false,
                exclude_names: None,
                exclude_archive_paths: None,
                include_archive_paths: None,
                respect_gitignore: false,
                follow_symlinks: false,
                replace_existing: false,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                password: None,
                compression_level: None,
                volume_size: Some(1024),
                volume_count: None,
                tzap_recovery_percentage: None,
                tzap_volume_loss_tolerance: Some(1),
                zip_compression: None,
                seven_z_solid: None,
                seven_z_threads: None,
                seven_z_chunk_size: None,
                seven_z_encrypt_file_names: None,
                tzap_certificates: None,
                tzap_bootstrap_sidecar: None,
                preserve_metadata: false,
            },
            &crate::job_registry::JobRegistry::new(),
        );

        let error = result.expect_err("TZAP-only tolerance must be rejected for ZIP");
        assert_eq!(error.code, "invalid_request");
        assert!(error.message.contains("only for TZAP"));
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_create_rejects_volume_loss_tolerance_without_split() {
        let workspace = create_temp_workspace("start-create-tolerance-without-split");
        let sources = workspace.join("sources");
        let destination = workspace.join("created.tzap");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::write(sources.join("one.txt"), b"one").expect("fixture should write");

        let result = start_create_internal(
            StartCreateRequest {
                sources: vec![sources.to_string_lossy().to_string()],
                destination_path: destination.to_string_lossy().to_string(),
                format: crate::dto::ArchiveFormatDto::Tzap,
                clean_source: false,
                exclude_names: None,
                exclude_archive_paths: None,
                include_archive_paths: None,
                respect_gitignore: false,
                follow_symlinks: false,
                replace_existing: false,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                password: None,
                compression_level: None,
                volume_size: None,
                volume_count: None,
                tzap_recovery_percentage: None,
                tzap_volume_loss_tolerance: Some(1),
                zip_compression: None,
                seven_z_solid: None,
                seven_z_threads: None,
                seven_z_chunk_size: None,
                seven_z_encrypt_file_names: None,
                tzap_certificates: None,
                tzap_bootstrap_sidecar: None,
                preserve_metadata: false,
            },
            &crate::job_registry::JobRegistry::new(),
        );

        let error = result.expect_err("tolerance without split must be rejected");
        assert_eq!(error.code, "invalid_request");
        assert!(error.message.contains("active split mode"));
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_tzap_create_rejects_incomplete_signing_identity() {
        let workspace = create_temp_workspace("start-create-tzap-incomplete-signing");
        let sources = workspace.join("sources");
        let destination = workspace.join("created.tzap");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::write(sources.join("one.txt"), b"one").expect("fixture should write");

        let result = start_create_internal(
            StartCreateRequest {
                sources: vec![sources.to_string_lossy().to_string()],
                destination_path: destination.to_string_lossy().to_string(),
                format: crate::dto::ArchiveFormatDto::Tzap,
                clean_source: false,
                exclude_names: None,
                exclude_archive_paths: None,
                include_archive_paths: None,
                respect_gitignore: false,
                follow_symlinks: false,
                replace_existing: false,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                password: None,
                compression_level: None,
                volume_size: None,
                volume_count: None,
                tzap_recovery_percentage: None,
                tzap_volume_loss_tolerance: None,
                zip_compression: None,
                seven_z_solid: None,
                seven_z_threads: None,
                seven_z_chunk_size: None,
                seven_z_encrypt_file_names: None,
                tzap_certificates: Some(crate::dto::TzapCertificateOptionsDto {
                    signing_selection: Some(crate::dto::TzapSigningSelectionDto::OneTimeCertificateAndKey {
                        certificate_path: "C:/certs/signer.pem".to_owned(),
                        private_key_path: "".to_owned(),
                        chain_paths: Vec::new(),
                        password: None,
                    }),
                    recipient_selection: None,
                }),
                tzap_bootstrap_sidecar: None,
                preserve_metadata: false,
            },
            &crate::job_registry::JobRegistry::new(),
        );

        let error = result.expect_err("incomplete signing identity must be rejected");
        assert_eq!(error.code, "invalid_request");
        assert!(error.message.contains("certificate") && error.message.contains("private key"));
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_tzap_create_rejects_password_with_recipient_selection() {
        let workspace = create_temp_workspace("start-create-tzap-password-recipient");
        let sources = workspace.join("sources");
        let destination = workspace.join("created.tzap");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::write(sources.join("one.txt"), b"one").expect("fixture should write");

        let result = start_create_internal(
            StartCreateRequest {
                sources: vec![sources.to_string_lossy().to_string()],
                destination_path: destination.to_string_lossy().to_string(),
                format: crate::dto::ArchiveFormatDto::Tzap,
                clean_source: false,
                exclude_names: None,
                exclude_archive_paths: None,
                include_archive_paths: None,
                respect_gitignore: false,
                follow_symlinks: false,
                replace_existing: false,
                destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
                password: Some("must-not-be-used-with-recipients".to_owned()),
                compression_level: None,
                volume_size: None,
                volume_count: None,
                tzap_recovery_percentage: None,
                tzap_volume_loss_tolerance: None,
                zip_compression: None,
                seven_z_solid: None,
                seven_z_threads: None,
                seven_z_chunk_size: None,
                seven_z_encrypt_file_names: None,
                tzap_certificates: Some(crate::dto::TzapCertificateOptionsDto {
                    signing_selection: Some(crate::dto::TzapSigningSelectionDto::None),
                    recipient_selection: Some(crate::dto::TzapRecipientSelectionDto {
                        recipient_key_ids: vec!["recipient-1".to_owned()],
                        contact_recipient_ids: Vec::new(),
                        one_time_certificate_paths: Vec::new(),
                    }),
                }),
                tzap_bootstrap_sidecar: None,
                preserve_metadata: false,
            },
            &crate::job_registry::JobRegistry::new(),
        );
        let error = result.expect_err("password and recipient encryption must be exclusive");
        assert_eq!(error.code, "invalid_request");
        assert!(error.message.contains("recipient") && error.message.contains("password"));
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_tzap_extract_job_reaches_terminal_and_outputs_expected_file() {
        let workspace = create_temp_workspace("start-extract-tzap");
        let sources = workspace.join("sources");
        let destination_archive = workspace.join("fixture.tzap");
        let extract_destination = workspace.join("extracted");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::create_dir_all(&extract_destination).expect("extract directory should exist");

        fs::write(sources.join("README.md"), b"# extractor").expect("fixture file should write");
        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination_archive.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Tzap,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let create_job = start_create_internal(create_request, &registry).expect("fixture create should start");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_poll.status, JobStatusDto::Completed);

        let extract_request = StartExtractRequest {
            archive_path: destination_archive.to_string_lossy().to_string(),
            destination_path: extract_destination.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Replace,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            entry_paths: None,
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };
        let extract_job = start_extract_internal(extract_request, &registry).expect("extract command should start a job");
        let (extract_poll, mut extract_events) = wait_for_job_terminal(&registry, &extract_job.job_id);
        extract_events.extend_from_slice(&extract_poll.events);

        assert_eq!(extract_poll.status, JobStatusDto::Completed);
        assert_eq!(extract_poll.kind, JobKindDto::TzapExtract);
        assert!(extract_events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Started)), "extract lifecycle should emit a started event",);
        assert!(extract_events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Completed)), "extract lifecycle should emit a completed event",);
        assert!(extract_poll.terminal_summary.is_some());

        assert_eq!(fs::read_to_string(extract_destination.join("sources").join("README.md")).expect("extracted README should be readable"), "# extractor");
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_extract_selected_tzap_folder_includes_its_whole_subtree() {
        let workspace = create_temp_workspace("extract-selected-tzap-folder");
        let sources = workspace.join("sources");
        let destination_archive = workspace.join("fixture.tzap");
        let extract_destination = workspace.join("extracted");
        fs::create_dir_all(sources.join("docs").join("nested")).expect("source directories should exist");
        fs::create_dir_all(&extract_destination).expect("extract directory should exist");

        fs::write(sources.join("docs").join("a.txt"), b"alpha").expect("folder file should write");
        fs::write(sources.join("docs").join("nested").join("b.txt"), b"beta").expect("nested file should write");
        fs::write(sources.join("other.txt"), b"other").expect("sibling file should write");
        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination_archive.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Tzap,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let create_job = start_create_internal(create_request, &registry).expect("fixture create should start");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_poll.status, JobStatusDto::Completed);

        let extract_request = StartExtractRequest {
            archive_path: destination_archive.to_string_lossy().to_string(),
            destination_path: extract_destination.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Replace,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            entry_paths: Some(vec!["sources/docs".to_string()]),
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };
        let extract_job = start_extract_internal(extract_request, &registry).expect("selected extract should start a job");
        let (extract_poll, mut extract_events) = wait_for_job_terminal(&registry, &extract_job.job_id);
        extract_events.extend_from_slice(&extract_poll.events);

        assert_eq!(extract_poll.status, JobStatusDto::Completed);
        let total_entries =
            extract_events.iter().find_map(|event| matches!(event.event_type, JobEventKindDto::Started).then_some(event.total_entries).flatten());
        assert!(total_entries.is_some_and(|total| total >= 2), "folder selection should count its descendants, got {total_entries:?}");
        let docs = extract_destination.join("sources").join("docs");
        assert_eq!(fs::read_to_string(docs.join("a.txt")).expect("folder file should extract"), "alpha");
        assert_eq!(fs::read_to_string(docs.join("nested").join("b.txt")).expect("nested file should extract"), "beta");
        assert!(!extract_destination.join("sources").join("other.txt").exists(), "unselected sibling should not extract");
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn whole_archive_extract_emits_incremental_entry_progress_events() {
        let workspace = create_temp_workspace("whole-archive-extract-progress");
        let sources = workspace.join("sources");
        let destination_archive = workspace.join("fixture.zip");
        let extract_destination = workspace.join("extracted");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::create_dir_all(&extract_destination).expect("extract directory should exist");

        // The shared progress coalescer (zmanager-core's ProgressCoalescer,
        // used identically by compression) only flushes a BytesProcessed
        // event once pending bytes cross a 4 MiB floor (or a 1-second
        // wall-clock interval elapses) - the very first record_activity call
        // of the whole job always flushes once for free, but a small fixture
        // can spend that one freebie on a zero-byte directory entry and then
        // never cross the floor again. Use one entry comfortably larger than
        // that floor so real incremental byte progress is unambiguous, not
        // dependent on which entry happens to claim the first free flush.
        // Uniform bytes compress away almost entirely, which trips the
        // archive engine's own zip-bomb guard (rejects expansion ratios past
        // 1000:1) before extraction can even begin. Use a cheap
        // pseudo-random fill so the payload is large but not absurdly
        // compressible.
        const PAYLOAD_BYTES: usize = 10 * 1024 * 1024;
        let mut payload = vec![0u8; PAYLOAD_BYTES];
        let mut state: u32 = 0x2545F491;
        for byte in payload.iter_mut() {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            *byte = (state & 0xff) as u8;
        }
        fs::write(sources.join("payload.bin"), payload).expect("fixture payload should write");
        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination_archive.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let create_job = start_create_internal(create_request, &registry).expect("fixture create should start");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_poll.status, JobStatusDto::Completed);

        let extract_request = StartExtractRequest {
            archive_path: destination_archive.to_string_lossy().to_string(),
            destination_path: extract_destination.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Replace,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            // No entry_paths and select_all left at its default (false, matching
            // what "Extract All" / the quick action send): this is the
            // whole-archive branch of start_extract_internal_with_origin_and_spawner
            // that previously built ExtractOptions with ..Default::default(),
            // leaving event_sink as None so no intermediate progress ever reached
            // the job registry.
            entry_paths: None,
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };
        let extract_job = start_extract_internal(extract_request, &registry).expect("extract command should start a job");
        let (extract_poll, mut extract_events) = wait_for_job_terminal(&registry, &extract_job.job_id);
        extract_events.extend_from_slice(&extract_poll.events);

        assert_eq!(extract_poll.status, JobStatusDto::Completed);

        let saw_bytes_processed =
            extract_events.iter().any(|event| matches!(event.event_type, JobEventKindDto::BytesProcessed) && event.total_bytes_processed.unwrap_or(0) > 0);
        assert!(
            saw_bytes_processed,
            "whole-archive extract should report incremental bytes-processed progress partway through a large entry, not jump straight from Started to Completed"
        );

        // The raw test-event log intentionally coalesces same-kind events
        // (record_test_event evicts older EntryStarted/EntryFinished/BytesProcessed
        // entries as new ones of the same kind arrive, mirroring how the real
        // snapshot channel only carries the latest state) so it cannot be used to
        // count how many entries were reported. Instead, read the same
        // progress_facts snapshot the frontend's deriveRetainedJobProgress
        // actually consumes: progressPercent stays null (rendering an
        // indeterminate "stuck" bar) unless totalBytes is known, and
        // processedBytes/processedEntries must reach the real totals for the
        // bar to visibly move and finish at 100% rather than jump there.
        let final_snapshot = registry.current_job_snapshot(&extract_job.job_id).expect("completed extract job should still have a readable snapshot");
        assert_eq!(
            final_snapshot.progress_facts.total_bytes,
            Some(PAYLOAD_BYTES as u64),
            "whole-archive extract should know the archive's total size up front so the frontend can compute a real progress percentage"
        );
        assert_eq!(
            final_snapshot.progress_facts.processed_bytes, PAYLOAD_BYTES as u64,
            "whole-archive extract should account for every extracted byte, not just report a terminal summary"
        );
        assert_eq!(
            final_snapshot.progress_facts.processed_entries, 2,
            "whole-archive extract should account for every extracted entry (the sources/ directory plus payload.bin), not just report a terminal summary"
        );
        assert_eq!(
            final_snapshot.progress_facts.total_entries,
            Some(2),
            "whole-archive extract should retain the planned entry count for file-based progress fallback"
        );

        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn selected_entries_extract_reports_known_total_bytes_up_front() {
        let workspace = create_temp_workspace("selected-extract-progress");
        let sources = workspace.join("sources");
        let destination_archive = workspace.join("fixture.zip");
        let extract_destination = workspace.join("extracted");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::create_dir_all(&extract_destination).expect("extract directory should exist");

        fs::write(sources.join("selected.bin"), vec![7u8; 256 * 1024]).expect("selected fixture payload should write");
        fs::write(sources.join("unselected.bin"), vec![9u8; 512 * 1024]).expect("unselected fixture payload should write");
        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination_archive.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let create_job = start_create_internal(create_request, &registry).expect("fixture create should start");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_poll.status, JobStatusDto::Completed);

        let extract_request = StartExtractRequest {
            archive_path: destination_archive.to_string_lossy().to_string(),
            destination_path: extract_destination.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Replace,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            entry_paths: Some(vec!["sources/selected.bin".to_string()]),
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };
        let extract_job = start_extract_internal(extract_request, &registry).expect("extract command should start a job");
        let (extract_poll, mut extract_events) = wait_for_job_terminal(&registry, &extract_job.job_id);
        extract_events.extend_from_slice(&extract_poll.events);

        assert_eq!(extract_poll.status, JobStatusDto::Completed);

        let started_event =
            extract_events.iter().find(|event| matches!(event.event_type, JobEventKindDto::Started)).expect("extract should emit a started event");
        assert_eq!(
            started_event.total_bytes,
            Some(256 * 1024),
            "selected-entry extract should know the selected entries' total size up front, not the whole archive's, and not leave it unknown"
        );

        let final_snapshot = registry.current_job_snapshot(&extract_job.job_id).expect("completed extract job should still have a readable snapshot");
        assert_eq!(
            final_snapshot.progress_facts.total_bytes,
            Some(256 * 1024),
            "the snapshot the frontend actually reads should carry the same known total, not just the raw Started event"
        );
        assert_eq!(final_snapshot.progress_facts.processed_bytes, 256 * 1024, "selected-entry extract should account for the selected entry's bytes");

        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_extract_renames_existing_destination_when_requested() {
        let workspace = create_temp_workspace("start-extract-rename-destination");
        let sources = workspace.join("sources");
        let destination_archive = workspace.join("fixture.zip");
        let extract_destination = workspace.join("extracted");
        let renamed_extract_destination = workspace.join("extracted 2");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::create_dir_all(&extract_destination).expect("existing extract directory should exist");
        fs::write(sources.join("README.md"), b"# extractor").expect("fixture file should write");
        fs::write(extract_destination.join("marker.txt"), b"keep").expect("existing destination marker should write");
        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination_archive.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let create_job = start_create_internal(create_request, &registry).expect("fixture create should start");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_poll.status, JobStatusDto::Completed);

        let extract_request = StartExtractRequest {
            archive_path: destination_archive.to_string_lossy().to_string(),
            destination_path: extract_destination.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Rename,
            destination_collision_strategy: DestinationCollisionStrategyDto::Rename,
            entry_paths: None,
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };
        let extract_job = start_extract_internal(extract_request, &registry).expect("extract command should start a renamed-destination job");
        let (extract_poll, _) = wait_for_job_terminal(&registry, &extract_job.job_id);

        assert_eq!(extract_poll.status, JobStatusDto::Completed);
        assert_eq!(fs::read_to_string(extract_destination.join("marker.txt")).expect("existing destination marker should remain"), "keep");
        assert!(renamed_extract_destination.join("sources").join("README.md").is_file(), "renamed extract destination should receive archive contents");
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn quick_compress_and_extract_end_to_end_collision_auto_renames_real_zip_files() {
        let workspace = create_temp_workspace("quick-action-real-zip-collision");
        let source_dir = workspace.join("xxx");
        let pre_existing_zip = workspace.join("xxx.zip");
        let expected_auto_renamed_zip = workspace.join("xxx 2.zip");

        fs::create_dir_all(&source_dir).expect("source dir create");
        fs::write(source_dir.join("sample.txt"), b"new compressed data").expect("write sample.txt");

        // Pre-create xxx.zip with original marker data
        fs::write(&pre_existing_zip, b"original existing archive marker").expect("write pre-existing zip");

        let registry = crate::job_registry::JobRegistry::new();

        // 1. Quick Compress step (replace_existing: false)
        let create_request = StartCreateRequest {
            sources: vec![source_dir.to_string_lossy().to_string()],
            destination_path: pre_existing_zip.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: false,
            destination_collision_strategy: DestinationCollisionStrategyDto::Rename,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };

        let create_job = start_create_internal(create_request, &registry).expect("quick compress command should start");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);

        assert_eq!(create_poll.status, JobStatusDto::Completed);
        assert_eq!(fs::read(&pre_existing_zip).expect("pre-existing zip should remain untouched"), b"original existing archive marker");
        assert!(expected_auto_renamed_zip.is_file(), "xxx 2.zip should be created automatically without error");

        // 2. Quick Extract step into existing folder (overwrite: Rename)
        let pre_existing_extract_dir = workspace.join("extract_out");
        let expected_auto_renamed_extract_dir = workspace.join("extract_out 2");
        fs::create_dir_all(&pre_existing_extract_dir).expect("create pre-existing extract dir");
        fs::write(pre_existing_extract_dir.join("old.txt"), b"old extract marker").expect("write old.txt");

        let extract_request = StartExtractRequest {
            archive_path: expected_auto_renamed_zip.to_string_lossy().to_string(),
            destination_path: pre_existing_extract_dir.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Rename,
            destination_collision_strategy: DestinationCollisionStrategyDto::Rename,
            entry_paths: None,
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };

        let extract_job = start_extract_internal(extract_request, &registry).expect("quick extract command should start");
        let (extract_poll, _) = wait_for_job_terminal(&registry, &extract_job.job_id);

        assert_eq!(extract_poll.status, JobStatusDto::Completed);
        assert_eq!(fs::read(pre_existing_extract_dir.join("old.txt")).expect("old extract marker should stay"), b"old extract marker");
        assert!(
            expected_auto_renamed_extract_dir.join("xxx").join("sample.txt").is_file(),
            "extract_out 2/xxx/sample.txt should be created with extracted archive content"
        );

        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn quick_compress_and_extract_folder_trees_end_to_end_collision() {
        let workspace = create_temp_workspace("quick-folder-tree-collision");
        let project_dir = workspace.join("my_project");
        let src_dir = project_dir.join("src");
        let docs_dir = project_dir.join("docs");

        fs::create_dir_all(&src_dir).expect("src dir create");
        fs::create_dir_all(&docs_dir).expect("docs dir create");
        fs::write(src_dir.join("main.rs"), b"fn main() {}").expect("write main.rs");
        fs::write(docs_dir.join("readme.md"), b"# My Project").expect("write readme.md");

        // 1. Pre-existing target archive collision when compressing a folder tree
        let pre_existing_archive = workspace.join("my_project.zip");
        let expected_auto_renamed_archive = workspace.join("my_project 2.zip");
        fs::write(&pre_existing_archive, b"existing archive marker").expect("write pre-existing my_project.zip");

        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![project_dir.to_string_lossy().to_string()],
            destination_path: pre_existing_archive.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: false,
            destination_collision_strategy: DestinationCollisionStrategyDto::Rename,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };

        let create_job = start_create_internal(create_request, &registry).expect("folder tree compress should start");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);

        assert_eq!(create_poll.status, JobStatusDto::Completed);
        assert_eq!(fs::read(&pre_existing_archive).expect("original archive should stay untouched"), b"existing archive marker");
        assert!(expected_auto_renamed_archive.is_file(), "my_project 2.zip should be created automatically for folder tree");

        // 2. Pre-existing target directory collision when extracting a folder tree
        let target_extract_base = workspace.join("out_dir");
        let existing_dest_folder = target_extract_base.join("my_project");
        let expected_renamed_dest_folder = target_extract_base.join("my_project 2");

        fs::create_dir_all(&existing_dest_folder).expect("create existing target dir");
        fs::write(existing_dest_folder.join("existing_file.txt"), b"do not overwrite me").expect("write existing marker file");

        let extract_request = StartExtractRequest {
            archive_path: expected_auto_renamed_archive.to_string_lossy().to_string(),
            destination_path: existing_dest_folder.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Rename,
            destination_collision_strategy: DestinationCollisionStrategyDto::Rename,
            entry_paths: None,
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };

        let extract_job = start_extract_internal(extract_request, &registry).expect("folder tree extract should start");
        let (extract_poll, _) = wait_for_job_terminal(&registry, &extract_job.job_id);

        assert_eq!(extract_poll.status, JobStatusDto::Completed);
        assert_eq!(fs::read(existing_dest_folder.join("existing_file.txt")).expect("existing file in target dir must be untouched"), b"do not overwrite me");
        assert!(expected_renamed_dest_folder.is_dir(), "my_project 2 directory should be created");
        assert_eq!(
            fs::read_to_string(expected_renamed_dest_folder.join("my_project").join("src").join("main.rs")).expect("nested main.rs should be extracted"),
            "fn main() {}"
        );
        assert_eq!(
            fs::read_to_string(expected_renamed_dest_folder.join("my_project").join("docs").join("readme.md")).expect("nested readme.md should be extracted"),
            "# My Project"
        );

        let _ = fs::remove_dir_all(&workspace);
    }

    fn assert_create_format_auto_renames(format: crate::dto::ArchiveFormatDto, initial_name: &str, expected_name: &str) {
        let workspace = create_temp_workspace(&format!("create-fmt-test-{}", initial_name.replace('.', "-")));
        fs::create_dir_all(&workspace).expect("workspace dir create");

        let source_dir = workspace.join("src_folder");
        fs::create_dir_all(&source_dir).expect("source dir create");
        fs::write(source_dir.join("file.txt"), b"test content").expect("write file.txt");

        let pre_existing_archive = workspace.join(initial_name);
        let expected_auto_renamed_archive = workspace.join(expected_name);
        fs::write(&pre_existing_archive, b"existing marker").expect("write pre-existing marker");

        let registry = crate::job_registry::JobRegistry::new();
        let create_request = StartCreateRequest {
            sources: vec![source_dir.to_string_lossy().to_string()],
            destination_path: pre_existing_archive.to_string_lossy().to_string(),
            format,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: false,
            destination_collision_strategy: DestinationCollisionStrategyDto::Rename,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };

        let create_job = start_create_internal(create_request, &registry).unwrap_or_else(|err| panic!("start_create failed for format {format:?}: {err:?}"));
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);

        assert_eq!(create_poll.status, JobStatusDto::Completed);
        assert_eq!(fs::read(&pre_existing_archive).expect("pre-existing archive must be untouched"), b"existing marker");
        assert!(expected_auto_renamed_archive.is_file(), "{expected_name} should be created automatically");

        let _ = fs::remove_dir_all(&workspace);
    }

    fn assert_extract_format_auto_renames(initial_folder_name: &str, expected_folder_name: &str) {
        let workspace = create_temp_workspace(&format!("extract-fmt-test-{}", initial_folder_name.replace(' ', "-")));
        let sources = workspace.join("src_content");
        let archive_file = workspace.join("test.zip");
        let pre_existing_dest = workspace.join(initial_folder_name);
        let expected_dest = workspace.join(expected_folder_name);

        fs::create_dir_all(&sources).expect("source dir");
        fs::write(sources.join("data.txt"), b"extracted content").expect("write data.txt");
        fs::create_dir_all(&pre_existing_dest).expect("existing dest dir");
        fs::write(pre_existing_dest.join("old.txt"), b"old marker").expect("write old marker");

        let registry = crate::job_registry::JobRegistry::new();
        let create_req = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: archive_file.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let c_job = start_create_internal(create_req, &registry).expect("zip create should start");
        wait_for_job_terminal(&registry, &c_job.job_id);

        let extract_req = StartExtractRequest {
            archive_path: archive_file.to_string_lossy().to_string(),
            destination_path: pre_existing_dest.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Rename,
            destination_collision_strategy: DestinationCollisionStrategyDto::Rename,
            entry_paths: None,
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };
        let e_job = start_extract_internal(extract_req, &registry).expect("extract should start");
        let (e_poll, _) = wait_for_job_terminal(&registry, &e_job.job_id);

        assert_eq!(e_poll.status, JobStatusDto::Completed);
        assert_eq!(fs::read(pre_existing_dest.join("old.txt")).expect("old marker should stay"), b"old marker");
        assert!(expected_dest.is_dir(), "{expected_folder_name} should be created");

        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn test_collision_auto_rename_create_zip() {
        assert_create_format_auto_renames(crate::dto::ArchiveFormatDto::Zip, "archive.zip", "archive 2.zip");
    }

    #[test]
    fn test_collision_auto_rename_create_seven_z() {
        assert_create_format_auto_renames(crate::dto::ArchiveFormatDto::SevenZ, "archive.7z", "archive 2.7z");
    }

    #[test]
    fn test_collision_auto_rename_create_tzap() {
        assert_create_format_auto_renames(crate::dto::ArchiveFormatDto::Tzap, "archive.tzap", "archive 2.tzap");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn test_collision_auto_rename_create_apple_archive() {
        assert_create_format_auto_renames(crate::dto::ArchiveFormatDto::AppleArchive, "archive.aar", "archive 2.aar");
    }

    #[test]
    fn test_collision_auto_rename_create_tar_gz() {
        assert_create_format_auto_renames(crate::dto::ArchiveFormatDto::TarGz, "archive.tar.gz", "archive 2.tar.gz");
    }

    #[test]
    fn test_collision_auto_rename_create_tar_zst() {
        assert_create_format_auto_renames(crate::dto::ArchiveFormatDto::TarZst, "archive.tar.zst", "archive 2.tar.zst");
    }

    #[test]
    fn test_collision_auto_rename_extract_zip_destination() {
        assert_extract_format_auto_renames("my_dest", "my_dest 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_seven_z_destination() {
        assert_extract_format_auto_renames("output_7z", "output_7z 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_tzap_destination() {
        assert_extract_format_auto_renames("output_tzap", "output_tzap 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_apple_archive_destination() {
        assert_extract_format_auto_renames("output_aar", "output_aar 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_tar_gz_destination() {
        assert_extract_format_auto_renames("output_targz", "output_targz 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_tar_zst_destination() {
        assert_extract_format_auto_renames("output_tarzst", "output_tarzst 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_iso_destination() {
        assert_extract_format_auto_renames("output_iso", "output_iso 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_deb_destination() {
        assert_extract_format_auto_renames("output_deb", "output_deb 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_rpm_destination() {
        assert_extract_format_auto_renames("output_rpm", "output_rpm 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_dmg_destination() {
        assert_extract_format_auto_renames("output_dmg", "output_dmg 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_cab_destination() {
        assert_extract_format_auto_renames("output_cab", "output_cab 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_wim_destination() {
        assert_extract_format_auto_renames("output_wim", "output_wim 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_rar_destination() {
        assert_extract_format_auto_renames("output_rar", "output_rar 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_tar_bz2_destination() {
        assert_extract_format_auto_renames("output_tarbz2", "output_tarbz2 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_tar_xz_destination() {
        assert_extract_format_auto_renames("output_tarxz", "output_tarxz 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_tar_lz4_destination() {
        assert_extract_format_auto_renames("output_tarlz4", "output_tarlz4 2");
    }

    #[test]
    fn test_collision_auto_rename_extract_7z_split_destination() {
        assert_extract_format_auto_renames("output_7zsplit", "output_7zsplit 2");
    }

    #[test]
    fn test_collision_auto_rename_create_sequential_increment_zip() {
        let workspace = create_temp_workspace("seq-inc-zip");
        fs::create_dir_all(&workspace).expect("workspace dir");
        let src = workspace.join("src");
        fs::create_dir_all(&src).expect("src dir");
        fs::write(src.join("a.txt"), b"seq data").expect("write a.txt");

        fs::write(workspace.join("seq.zip"), b"1").expect("write seq.zip");
        fs::write(workspace.join("seq 2.zip"), b"2").expect("write seq 2.zip");
        fs::write(workspace.join("seq 3.zip"), b"3").expect("write seq 3.zip");

        let registry = crate::job_registry::JobRegistry::new();
        let create_req = StartCreateRequest {
            sources: vec![src.to_string_lossy().to_string()],
            destination_path: workspace.join("seq.zip").to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: false,
            destination_collision_strategy: DestinationCollisionStrategyDto::Rename,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let job = start_create_internal(create_req, &registry).expect("job start");
        let (poll, _) = wait_for_job_terminal(&registry, &job.job_id);

        assert_eq!(poll.status, JobStatusDto::Completed);
        assert!(workspace.join("seq 4.zip").is_file());
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn test_collision_auto_rename_create_sequential_increment_seven_z() {
        let workspace = create_temp_workspace("seq-inc-7z");
        fs::create_dir_all(&workspace).expect("workspace dir");
        let src = workspace.join("src");
        fs::create_dir_all(&src).expect("src dir");
        fs::write(src.join("a.txt"), b"seq data").expect("write a.txt");

        fs::write(workspace.join("seq.7z"), b"1").expect("write seq.7z");
        fs::write(workspace.join("seq 2.7z"), b"2").expect("write seq 2.7z");

        let registry = crate::job_registry::JobRegistry::new();
        let create_req = StartCreateRequest {
            sources: vec![src.to_string_lossy().to_string()],
            destination_path: workspace.join("seq.7z").to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::SevenZ,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: false,
            destination_collision_strategy: DestinationCollisionStrategyDto::Rename,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let job = start_create_internal(create_req, &registry).expect("job start");
        let (poll, _) = wait_for_job_terminal(&registry, &job.job_id);

        assert_eq!(poll.status, JobStatusDto::Completed);
        assert!(workspace.join("seq 3.7z").is_file());
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn test_collision_auto_rename_create_sequential_increment_tzap() {
        let workspace = create_temp_workspace("seq-inc-tzap");
        fs::create_dir_all(&workspace).expect("workspace dir");
        let src = workspace.join("src");
        fs::create_dir_all(&src).expect("src dir");
        fs::write(src.join("a.txt"), b"seq data").expect("write a.txt");

        fs::write(workspace.join("seq.tzap"), b"1").expect("write seq.tzap");
        fs::write(workspace.join("seq 2.tzap"), b"2").expect("write seq 2.tzap");

        let registry = crate::job_registry::JobRegistry::new();
        let create_req = StartCreateRequest {
            sources: vec![src.to_string_lossy().to_string()],
            destination_path: workspace.join("seq.tzap").to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Tzap,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: false,
            destination_collision_strategy: DestinationCollisionStrategyDto::Rename,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let job = start_create_internal(create_req, &registry).expect("job start");
        let (poll, _) = wait_for_job_terminal(&registry, &job.job_id);

        assert_eq!(poll.status, JobStatusDto::Completed);
        assert!(workspace.join("seq 3.tzap").is_file());
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn test_collision_auto_rename_extract_sequential_increment_folder() {
        assert_extract_format_auto_renames("seq_out 2", "seq_out 2 2");
    }

    #[test]
    fn test_collision_auto_rename_create_with_dots_in_filename() {
        assert_create_format_auto_renames(crate::dto::ArchiveFormatDto::Zip, "my.app.v1.0.zip", "my.app.v1.0 2.zip");
    }

    #[test]
    fn test_collision_auto_rename_create_replace_existing_overwrites() {
        let workspace = create_temp_workspace("create-replace-overwrite");
        let src = workspace.join("src");
        let dest = workspace.join("target.zip");

        fs::create_dir_all(&src).expect("src dir");
        fs::write(src.join("new.txt"), b"new").expect("write new");
        fs::write(&dest, b"old content").expect("write old content");

        let registry = crate::job_registry::JobRegistry::new();
        let req = StartCreateRequest {
            sources: vec![src.to_string_lossy().to_string()],
            destination_path: dest.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };

        let job = start_create_internal(req, &registry).expect("start create");
        let (poll, _) = wait_for_job_terminal(&registry, &job.job_id);

        assert_eq!(poll.status, JobStatusDto::Completed);
        assert_ne!(fs::read(&dest).expect("dest read"), b"old content", "replace_existing: true should overwrite existing destination file");
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn test_collision_auto_rename_extract_replace_overwrites_existing() {
        let workspace = create_temp_workspace("extract-replace-overwrite");
        let src = workspace.join("src");
        let archive = workspace.join("data.zip");
        let dest = workspace.join("extract_target");

        fs::create_dir_all(&src).expect("src dir");
        fs::write(src.join("data.txt"), b"new extracted content").expect("write data.txt");
        fs::create_dir_all(&dest).expect("dest dir");

        let registry = crate::job_registry::JobRegistry::new();
        let c_req = StartCreateRequest {
            sources: vec![src.to_string_lossy().to_string()],
            destination_path: archive.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let c_job = start_create_internal(c_req, &registry).expect("c_job");
        wait_for_job_terminal(&registry, &c_job.job_id);

        let e_req = StartExtractRequest {
            archive_path: archive.to_string_lossy().to_string(),
            destination_path: dest.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Replace,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            entry_paths: None,
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };
        let e_job = start_extract_internal(e_req, &registry).expect("e_job");
        let (e_poll, _) = wait_for_job_terminal(&registry, &e_job.job_id);

        assert_eq!(e_poll.status, JobStatusDto::Completed);
        assert!(!workspace.join("extract_target 2").exists(), "no auto-renamed 2-folder created on replace");
        assert_eq!(fs::read_to_string(dest.join("src").join("data.txt")).expect("read data.txt"), "new extracted content");
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_extract_job_reaches_terminal_and_outputs_expected_file() {
        let workspace = create_temp_workspace("start-extract");
        let sources = workspace.join("sources");
        let destination_archive = workspace.join("fixture.zip");
        let extract_destination = workspace.join("extracted");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::create_dir_all(&extract_destination).expect("extract directory should exist");

        fs::write(sources.join("README.md"), b"# extractor").expect("fixture file should write");
        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination_archive.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let create_job = start_create_internal(create_request, &registry).expect("fixture create should start");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_poll.status, JobStatusDto::Completed);

        let extract_request = StartExtractRequest {
            archive_path: destination_archive.to_string_lossy().to_string(),
            destination_path: extract_destination.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Replace,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            entry_paths: None,
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };
        let extract_job = start_extract_internal(extract_request, &registry).expect("extract command should start a job");
        let (extract_poll, mut extract_events) = wait_for_job_terminal(&registry, &extract_job.job_id);
        extract_events.extend_from_slice(&extract_poll.events);

        let extracted_file = extract_destination.join("sources").join("README.md");

        assert_eq!(extract_poll.status, JobStatusDto::Completed);
        assert_eq!(extract_poll.kind, JobKindDto::ZipExtract);
        assert!(extract_events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Completed)), "extract lifecycle should emit a completed event",);
        assert!(extracted_file.is_file());
        assert_eq!(fs::read_to_string(&extracted_file).expect("extracted file should be readable"), "# extractor");
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_extract_selected_entries_uses_job_lifecycle() {
        let workspace = create_temp_workspace("start-extract-selected");
        let sources = workspace.join("sources");
        let destination_archive = workspace.join("fixture.zip");
        let extract_destination = workspace.join("selected");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::create_dir_all(&extract_destination).expect("extract directory should exist");

        fs::write(sources.join("keep.txt"), b"keep me").expect("selected fixture should write");
        fs::write(sources.join("skip.txt"), b"skip me").expect("unselected fixture should write");

        let registry = crate::job_registry::JobRegistry::new();
        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination_archive.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let create_job = start_create_internal(create_request, &registry).expect("fixture create should start");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_poll.status, JobStatusDto::Completed);

        let extract_request = StartExtractRequest {
            archive_path: destination_archive.to_string_lossy().to_string(),
            destination_path: extract_destination.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Replace,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            entry_paths: Some(vec!["sources/keep.txt".to_string()]),
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };
        let extract_job = start_extract_internal(extract_request, &registry).expect("selected extract command should start a job");
        let (extract_poll, mut extract_events) = wait_for_job_terminal(&registry, &extract_job.job_id);
        extract_events.extend_from_slice(&extract_poll.events);

        let extracted_file = extract_destination.join("sources").join("keep.txt");
        let skipped_file = extract_destination.join("sources").join("skip.txt");

        assert_eq!(extract_poll.status, JobStatusDto::Completed);
        assert_eq!(extract_poll.kind, JobKindDto::ZipExtract);
        let finished_event = extract_events
            .iter()
            .find(|event| matches!(event.event_type, JobEventKindDto::EntryFinished))
            .expect("selected extract should retain the latest finished entry for file counts");
        assert_eq!(finished_event.entries, Some(1));
        assert_eq!(finished_event.total_entries, Some(1));
        assert!(
            extract_events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Completed)),
            "selected extract lifecycle should emit a completed event",
        );
        assert!(
            extract_poll.terminal_summary.as_ref().is_some_and(|summary| summary.written_entries == 1),
            "selected extract should include a one-entry terminal summary",
        );
        assert!(extracted_file.is_file());
        assert!(!skipped_file.exists());
        assert_eq!(fs::read_to_string(&extracted_file).expect("selected file should be readable"), "keep me");
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_create_rejects_directory_destination_path() {
        let workspace = create_temp_workspace("start-create-directory-destination");
        let sources = workspace.join("sources");
        let destination = workspace.join("destination-folder");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::create_dir_all(&destination).expect("destination directory should exist");
        fs::write(sources.join("hello.txt"), b"hello from create").expect("fixture file should write");
        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Tzap,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };

        let error = start_create_internal(create_request, &registry).expect_err("directory destination should fail");
        assert_eq!(error.code, crate::constants::COMMAND_ERROR_INVALID_REQUEST);
        assert!(error.message.contains("file path"));
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_start_create_rejects_missing_source() {
        let workspace = create_temp_workspace("start-create-missing-source");
        let missing_source = workspace.join("does-not-exist");
        let destination = workspace.join("created.tzap");
        let registry = crate::job_registry::JobRegistry::new();

        let create_request = StartCreateRequest {
            sources: vec![missing_source.to_string_lossy().to_string()],
            destination_path: destination.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Tzap,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };

        let error = start_create_internal(create_request, &registry).expect_err("missing source should fail");
        assert_eq!(error.code, crate::constants::COMMAND_ERROR_NOT_FOUND);
        assert!(error.message.contains("source path does not exist"));
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn selected_extract_reports_cancelled_without_completed_event_when_token_is_cancelled() {
        // run_extract_job itself only ever returns Ok/Err (it no longer has its
        // own "cancelled" short-circuit); a pre-cancelled job still ends up
        // Cancelled because the registry converts any terminal Failed/Completed
        // event into Cancelled once a cancel has been requested (see
        // emit_direct_event), which is the same generic mechanism the
        // whole-archive path has always relied on for this. A missing archive
        // is enough to force that terminal Err without needing a real fixture.
        let registry = crate::job_registry::JobRegistry::new();
        let (response, token) = registry.create_job(JobKindDto::ZipExtract);
        registry.request_cancel(&response.job_id).expect("cancel should target the selected extract job");
        assert!(token.is_cancelled(), "registry cancellation should mark the selected extract token");

        let mut sink = JobEventCollector::new(&registry, response.job_id.clone());
        let error = run_extract_job(
            "unused.zip",
            "unused-destination",
            &["sources/keep.txt".to_string()],
            &[],
            None,
            None,
            extraction_policy(OverwritePolicyDto::Replace, 0, false, &[]),
            false,
            TzapRestoreOptions::default(),
            &token,
            &mut sink,
            JobKindDto::ZipExtract,
            None,
            None,
            None,
        )
        .expect_err("missing archive should fail to open");
        registry.emit_direct_event(&response.job_id, JobEventDto::failed_from_command_error(JobKindDto::ZipExtract, error));

        let poll = registry.take_test_events(&response.job_id).expect("cancelled selected extract job should be pollable");

        assert_eq!(poll.status, JobStatusDto::Cancelled);
        assert!(poll.events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Cancelled)), "selected extract should emit a cancelled event",);
        assert!(!poll.events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Completed)), "cancelled selected extract must not emit completed",);
    }

    #[test]
    fn command_boundary_test_archive_job_reaches_terminal_for_valid_zip() {
        let workspace = create_temp_workspace("test-archive-valid");
        let sources = workspace.join("sources");
        let destination_archive = workspace.join("fixture.zip");
        fs::create_dir_all(&sources).expect("source directory should exist");
        fs::write(sources.join("hello.txt"), b"hello from test").expect("fixture file should write");

        let registry = crate::job_registry::JobRegistry::new();
        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination_archive.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Zip,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: true,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let create_job = start_create_internal(create_request, &registry).expect("fixture create should start");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_poll.status, JobStatusDto::Completed);

        let test_job = start_test_archive_internal(
            TestArchiveRequest { archive_path: destination_archive.to_string_lossy().to_string(), entry_paths: None, password: None },
            &registry,
        )
        .expect("test archive command should start a job");
        let (test_poll, mut test_events) = wait_for_job_terminal(&registry, &test_job.job_id);
        test_events.extend_from_slice(&test_poll.events);

        assert_eq!(test_poll.status, JobStatusDto::Completed);
        assert_eq!(test_poll.kind, JobKindDto::TestArchive);
        assert!(test_events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Started)), "test lifecycle should emit a started event",);
        assert!(test_events.iter().any(|event| matches!(event.event_type, JobEventKindDto::Completed)), "test lifecycle should emit a completed event",);
        assert!(test_poll.terminal_summary.as_ref().is_some_and(|summary| summary.written_entries > 0), "successful test should include a terminal summary",);

        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn command_boundary_test_archive_job_reports_failed_for_corrupt_zip() {
        let workspace = create_temp_workspace("test-archive-corrupt");
        let archive_path = workspace.join("corrupt.zip");
        fs::write(&archive_path, b"this is not a valid zip archive").expect("corrupt archive fixture should write");

        let registry = crate::job_registry::JobRegistry::new();
        let test_job = start_test_archive_internal(
            TestArchiveRequest { archive_path: archive_path.to_string_lossy().to_string(), entry_paths: None, password: None },
            &registry,
        )
        .expect("test archive command should start a job");
        let (test_poll, mut test_events) = wait_for_job_terminal(&registry, &test_job.job_id);
        test_events.extend_from_slice(&test_poll.events);

        assert_eq!(test_poll.status, JobStatusDto::Failed);
        assert_eq!(test_poll.kind, JobKindDto::TestArchive);
        assert!(test_poll.terminal_summary.is_none());
        assert!(
            test_events
                .iter()
                .any(|event| { matches!(event.event_type, JobEventKindDto::Failed) && event.message.as_ref().is_some_and(|message| !message.is_empty()) }),
            "failed test should emit a failure event with a message",
        );

        let _ = fs::remove_dir_all(&workspace);
    }

    #[cfg(unix)]
    #[test]
    fn list_archive_inaccessible_source_maps_to_io_error() {
        let workspace = create_temp_workspace("permission-denied");
        let archive_path = workspace.join("locked.zip");
        fs::write(&archive_path, b"not a real archive").expect("fixture should be written");

        let mut permissions = fs::metadata(&archive_path).expect("fixture metadata should be readable").permissions();
        permissions.set_mode(0o000);
        fs::set_permissions(&archive_path, permissions.clone()).expect("permissions should be restricted");

        if fs::File::open(&archive_path).is_ok() {
            permissions.set_mode(0o644);
            let _ = fs::set_permissions(&archive_path, permissions);
            let _ = fs::remove_dir_all(&workspace);
            return;
        }

        let error = list_archive(crate::dto::ListArchiveRequest { archive_path: archive_path.to_string_lossy().to_string(), password: None }).unwrap_err();

        assert_eq!(error.code, constants::COMMAND_ERROR_IO_ERROR);
        assert!(!error.retryable, "permission denied should not be marked retryable",);

        permissions.set_mode(0o644);
        let _ = fs::set_permissions(&archive_path, permissions);
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn normalize_non_empty_paths_preserves_reserved_names() {
        let normalized =
            normalize_non_empty_paths(&[r"C:\CON\archive.zip".to_string(), r"D:\AUX\report.TAR.ZST".to_string(), r"\\server\\NUL\bundle.tZAP".to_string()])
                .expect("reserved-looking names should parse as paths");

        assert_eq!(normalized[0].to_string_lossy(), r"C:\CON\archive.zip");
        assert_eq!(normalized[1].to_string_lossy(), r"D:\AUX\report.TAR.ZST");
        assert_eq!(normalized[2].to_string_lossy(), r"\\server\\NUL\bundle.tZAP");
    }

    #[cfg(windows)]
    #[test]
    fn windows_case_collision_is_os_case_insensitive() {
        let workspace = create_temp_workspace("case-collision");
        let root = workspace.join("root");
        let lower = root.join("archive.zip");
        let upper = root.join("ARCHIVE.ZIP");

        fs::create_dir_all(&root).expect("case-collision workspace should be created");
        fs::write(&lower, b"lower-path").expect("baseline file should be written");
        let lower_canonical = lower.canonicalize().expect("canonical path should resolve");
        let upper_canonical = upper.canonicalize().expect("case variant should resolve to same file");

        assert_eq!(lower_canonical, upper_canonical);
        let read = fs::read_to_string(&upper).expect("case-variant path should resolve");
        assert_eq!(read, "lower-path");

        let normalized =
            normalize_non_empty_paths(&[lower.to_string_lossy().to_string(), upper.to_string_lossy().to_string()]).expect("case-variant paths should parse");
        assert_eq!(normalized.len(), 2);
        let _ = fs::remove_dir_all(&workspace);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_case_variants_are_distinct_paths() {
        let workspace = create_temp_workspace("case-variance");
        let root = workspace.join("root");
        let lower = root.join("archive.zip");
        let upper = root.join("ARCHIVE.ZIP");

        fs::create_dir_all(&root).expect("case-variant workspace should be created");
        fs::write(&lower, b"lower-path").expect("lowercase baseline file should be written");
        fs::write(&upper, b"upper-path").expect("uppercase path should be separate file on case-sensitive FS");

        assert_ne!(
            lower.canonicalize().expect("lower file path should resolve").to_string_lossy().to_string(),
            upper.canonicalize().expect("upper file path should resolve").to_string_lossy().to_string(),
        );

        assert_eq!(fs::read_to_string(&lower).expect("lowercase file should be readable"), "lower-path");
        assert_eq!(fs::read_to_string(&upper).expect("uppercase file should be readable"), "upper-path");

        let _ = fs::remove_dir_all(&workspace);
    }

    #[cfg(windows)]
    #[test]
    fn windows_long_filename_semantics_remain_stable_for_create() {
        let workspace = create_temp_workspace("long-name");
        let root = workspace.join("root");
        let long_name = format!("{}.zip", "a".repeat(140));
        let long_path = root.join(long_name);

        fs::create_dir_all(&root).expect("long-name workspace should be created");
        fs::write(&long_path, b"ok").expect("long filenames should be writable");

        let normalized = normalize_non_empty_paths(&[long_path.to_string_lossy().to_string()]).expect("long filename should normalize");
        assert_eq!(normalized[0].to_string_lossy(), long_path.to_string_lossy().to_string());
        assert!(fs::metadata(&long_path).is_ok());

        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn next_available_destination_path_handles_all_format_types_and_compound_extensions() {
        let workspace = create_temp_workspace("collision-formats");
        fs::create_dir_all(&workspace).expect("workspace directory should exist");

        // Test cases: (file/dir name to pre-create, expected next path suffix)
        let cases = vec![
            ("archive.zip", "archive 2.zip"),
            ("archive.7z", "archive 2.7z"),
            ("archive.tzap", "archive 2.tzap"),
            ("archive.aar", "archive 2.aar"),
            ("archive.aea", "archive 2.aea"),
            ("archive.apk", "archive 2.apk"),
            ("archive.appx", "archive 2.appx"),
            ("archive.br", "archive 2.br"),
            ("archive.bz2", "archive 2.bz2"),
            ("archive.cab", "archive 2.cab"),
            ("archive.cbr", "archive 2.cbr"),
            ("archive.cpio", "archive 2.cpio"),
            ("archive.deb", "archive 2.deb"),
            ("archive.dmg", "archive 2.dmg"),
            ("archive.gz", "archive 2.gz"),
            ("archive.img", "archive 2.img"),
            ("archive.ipa", "archive 2.ipa"),
            ("archive.iso", "archive 2.iso"),
            ("archive.jar", "archive 2.jar"),
            ("archive.lrz", "archive 2.lrz"),
            ("archive.lz", "archive 2.lz"),
            ("archive.lz4", "archive 2.lz4"),
            ("archive.lzma", "archive 2.lzma"),
            ("archive.lzo", "archive 2.lzo"),
            ("archive.rar", "archive 2.rar"),
            ("archive.rpm", "archive 2.rpm"),
            ("archive.tar", "archive 2.tar"),
            ("archive.tbz2", "archive 2.tbz2"),
            ("archive.tgz", "archive 2.tgz"),
            ("archive.txz", "archive 2.txz"),
            ("archive.tzst", "archive 2.tzst"),
            ("archive.war", "archive 2.war"),
            ("archive.wim", "archive 2.wim"),
            ("archive.xar", "archive 2.xar"),
            ("archive.xpi", "archive 2.xpi"),
            ("archive.xz", "archive 2.xz"),
            ("archive.z", "archive 2.z"),
            ("archive.zipx", "archive 2.zipx"),
            ("archive.zst", "archive 2.zst"),
            ("archive.tar.br", "archive 2.tar.br"),
            ("archive.tar.bz2", "archive 2.tar.bz2"),
            ("archive.tar.gz", "archive 2.tar.gz"),
            ("archive.tar.lrz", "archive 2.tar.lrz"),
            ("archive.tar.lz", "archive 2.tar.lz"),
            ("archive.tar.lz4", "archive 2.tar.lz4"),
            ("archive.tar.lzma", "archive 2.tar.lzma"),
            ("archive.tar.lzo", "archive 2.tar.lzo"),
            ("archive.tar.xz", "archive 2.tar.xz"),
            ("archive.tar.z", "archive 2.tar.z"),
            ("archive.tar.zst", "archive 2.tar.zst"),
            ("archive.7z.001", "archive 2.7z.001"),
            ("my_folder", "my_folder 2"),
        ];

        for (name, expected_name) in cases {
            let target = workspace.join(name);
            if name.contains('.') && !name.ends_with("folder") {
                fs::write(&target, b"existing archive").expect("fixture file write");
            } else {
                fs::create_dir_all(&target).expect("fixture dir create");
            }

            let resolved = next_available_destination_path(&target.to_string_lossy());
            let expected_path = workspace.join(expected_name);
            assert_eq!(PathBuf::from(resolved), expected_path, "collision resolution for {name} should equal {expected_name}");
        }

        // Sequential collision check: target, target 2, target 3 -> target 4
        let seq_base = workspace.join("seq.zip");
        fs::write(&seq_base, b"1").expect("write seq.zip");
        fs::write(workspace.join("seq 2.zip"), b"2").expect("write seq 2.zip");
        fs::write(workspace.join("seq 3.zip"), b"3").expect("write seq 3.zip");

        let seq_resolved = next_available_destination_file_path(&seq_base.to_string_lossy());
        assert_eq!(PathBuf::from(seq_resolved), workspace.join("seq 4.zip"));

        // Directory collision with dots in folder names (e.g. version numbers and installer names)
        let dir_cases = vec![
            ("MPC-BE.1.9.1.x64-installer", "MPC-BE.1.9.1.x64-installer 2"),
            ("node-v20.10.0", "node-v20.10.0 2"),
            ("my.backup.folder.tar.gz", "my.backup.folder.tar.gz 2"),
        ];

        for (dir_name, expected_name) in dir_cases {
            let target_dir = workspace.join(dir_name);
            fs::create_dir_all(&target_dir).expect("fixture dir create");
            let resolved = next_available_destination_directory_path(&target_dir.to_string_lossy());
            assert_eq!(PathBuf::from(resolved), workspace.join(expected_name));
        }

        // Sequential directory collision check
        let seq_dir = workspace.join("MPC-BE.1.9.1.x64-installer");
        fs::create_dir_all(workspace.join("MPC-BE.1.9.1.x64-installer 2")).expect("create dir 2");
        let seq_dir_resolved = next_available_destination_directory_path(&seq_dir.to_string_lossy());
        assert_eq!(PathBuf::from(seq_dir_resolved), workspace.join("MPC-BE.1.9.1.x64-installer 3"));

        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn extract_does_not_rename_destination_folder_when_collision_strategy_is_refuse_even_with_overwrite_rename() {
        let workspace = create_temp_workspace("extract-refuse-collision");
        let sources = workspace.join("sources");
        fs::create_dir_all(&sources).expect("sources workspace should be created");
        fs::write(sources.join("README.md"), b"hello").expect("readme should be created");

        let destination_archive = workspace.join("archive.tzap");
        let registry = JobRegistry::new();
        let create_request = StartCreateRequest {
            sources: vec![sources.to_string_lossy().to_string()],
            destination_path: destination_archive.to_string_lossy().to_string(),
            format: crate::dto::ArchiveFormatDto::Tzap,
            clean_source: false,
            exclude_names: None,
            exclude_archive_paths: None,
            include_archive_paths: None,
            respect_gitignore: false,
            follow_symlinks: false,
            replace_existing: false,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            password: None,
            compression_level: None,
            volume_size: None,
            volume_count: None,
            tzap_recovery_percentage: None,
            tzap_volume_loss_tolerance: None,
            zip_compression: None,
            seven_z_solid: None,
            seven_z_threads: None,
            seven_z_chunk_size: None,
            seven_z_encrypt_file_names: None,
            tzap_certificates: None,
            tzap_bootstrap_sidecar: None,
            preserve_metadata: false,
        };
        let create_job = start_create_internal(create_request, &registry).expect("fixture create should start");
        let (create_poll, _) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(create_poll.status, JobStatusDto::Completed);

        let extract_destination = workspace.join("Downloads");
        fs::create_dir_all(&extract_destination).expect("Downloads folder exists");

        let extract_request = StartExtractRequest {
            archive_path: destination_archive.to_string_lossy().to_string(),
            destination_path: extract_destination.to_string_lossy().to_string(),
            password: None,
            recipient_key_id: None,
            overwrite: OverwritePolicyDto::Rename,
            destination_collision_strategy: DestinationCollisionStrategyDto::Refuse,
            entry_paths: None,
            select_all: false,
            excluded_entry_paths: Vec::new(),
            strip_components: 0,
            flatten_paths: false,
            deduplicate_root: false,
            tzap_restore_policy: TzapRestorePolicyDto::Portable,
            tzap_allow_degraded: false,
            ignore_symlinks: false,
            locale: None,
        };
        let extract_job = start_extract_internal(extract_request, &registry).expect("extract command should start");
        let (extract_poll, _) = wait_for_job_terminal(&registry, &extract_job.job_id);

        assert_eq!(extract_poll.status, JobStatusDto::Completed);
        // Downloads 2 must NOT exist
        assert!(!workspace.join("Downloads 2").exists(), "Downloads 2 must not be created");
        // Output must be directly inside Downloads
        assert!(extract_destination.join("sources").join("README.md").is_file(), "contents must extract directly into destination folder");
        let deduplicated = workspace.join("deduplicated");
        let request = serde_json::from_value(serde_json::json!({
            "archivePath": destination_archive,
            "destinationPath": deduplicated,
            "overwrite": "replace",
            "deduplicateRoot": true,
        }))
        .unwrap();
        let job = start_extract_internal(request, &registry).unwrap();
        let (poll, events) = wait_for_job_terminal(&registry, &job.job_id);
        assert_eq!(poll.status, JobStatusDto::Completed, "{events:?}");
        assert_eq!(fs::read(deduplicated.join("README.md")).unwrap(), b"hello");
        assert!(!deduplicated.join("sources").exists());
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn extract_all_flattens_mixed_depths_and_renames_duplicate_names() {
        let workspace = create_temp_workspace("extract-flat");
        let sources = workspace.join("sources");
        fs::create_dir_all(sources.join("nested/deep")).unwrap();
        fs::create_dir_all(sources.join("other")).unwrap();
        fs::write(sources.join("README.md"), b"root").unwrap();
        fs::write(sources.join("nested/deep/same.txt"), b"nested").unwrap();
        fs::write(sources.join("other/same.txt"), b"other").unwrap();
        let registry = JobRegistry::new();

        for format in ["tzap", "zip", "sevenZ"] {
            let archive = workspace.join(format!("archive.{}", if format == "sevenZ" { "7z" } else { format }));
            let destination = workspace.join(format);
            let create = serde_json::from_value(serde_json::json!({
                "sources": [sources.join("README.md"), sources.join("nested"), sources.join("other")],
                "destinationPath": archive,
                "format": format,
                "replaceExisting": false,
            }))
            .unwrap();
            let job = start_create_internal(create, &registry).unwrap();
            let (poll, events) = wait_for_job_terminal(&registry, &job.job_id);
            assert_eq!(poll.status, JobStatusDto::Completed, "{format}: {events:?}");
            fs::create_dir(&destination).unwrap();
            fs::write(destination.join("same.txt"), b"existing").unwrap();
            let extract = serde_json::from_value(serde_json::json!({
                "archivePath": archive,
                "destinationPath": destination,
                "overwrite": "rename",
                "flattenPaths": true,
            }))
            .unwrap();
            let job = start_extract_internal(extract, &registry).unwrap();
            let (poll, events) = wait_for_job_terminal(&registry, &job.job_id);
            assert_eq!(poll.status, JobStatusDto::Completed, "{format}: {events:?}");
            assert_eq!(fs::read(destination.join("README.md")).unwrap(), b"root");
            assert_eq!(fs::read(destination.join("same.txt")).unwrap(), b"existing");
            let mut renamed = ["same 2.txt", "same 3.txt"].map(|path| fs::read(destination.join(path)).unwrap());
            renamed.sort();
            assert_eq!(renamed, [b"nested".to_vec(), b"other".to_vec()]);
            assert_eq!(fs::read_dir(destination).unwrap().count(), 4);
        }
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn extract_all_tzap_renames_entry_collisions() {
        let workspace = create_temp_workspace("extract-tzap-rename-entries");
        let sources = workspace.join("sources");
        let archive = workspace.join("archive.tzap");
        fs::create_dir(&sources).unwrap();
        fs::write(sources.join("README.md"), b"archived file").unwrap();
        let registry = JobRegistry::new();
        let create_request = serde_json::from_value(serde_json::json!({
            "sources": [sources],
            "destinationPath": archive,
            "format": "tzap",
            "replaceExisting": false,
        }))
        .unwrap();
        let create_job = start_create_internal(create_request, &registry).unwrap();
        let (poll, events) = wait_for_job_terminal(&registry, &create_job.job_id);
        assert_eq!(poll.status, JobStatusDto::Completed, "{events:?}");

        let blocked = workspace.join("archive.png");
        let occupied = workspace.join("archive.png 2");
        let in_use = workspace.join("archive.png 3");
        let output = workspace.join("archive.png 4");
        fs::write(&blocked, b"original file").unwrap();
        fs::write(&occupied, b"occupied name").unwrap();
        let _reservation = destination_reservation::try_reserve(&in_use).unwrap();
        let request = serde_json::from_value(serde_json::json!({
            "archivePath": archive,
            "destinationPath": blocked,
            "overwrite": "ask",
            "destinationCollisionStrategy": "renameIfBlocked",
            "tzapAllowDegraded": true,
        }))
        .unwrap();
        let job = start_extract_internal(request, &registry).unwrap();
        let (poll, events) = wait_for_job_terminal(&registry, &job.job_id);
        assert_eq!(poll.status, JobStatusDto::Completed, "{events:?}");
        let snapshot = registry.current_job_snapshot(&job.job_id).unwrap();
        assert_eq!(Path::new(&snapshot.output_artifacts[0].path), output);
        assert_eq!(fs::read(blocked).unwrap(), b"original file");
        assert_eq!(fs::read(occupied).unwrap(), b"occupied name");
        assert!(!in_use.exists());
        assert_eq!(fs::read(output.join("sources/README.md")).unwrap(), b"archived file");

        let extract_with_rename = |destination: &Path, renamed: &str| {
            let request = serde_json::from_value(serde_json::json!({
                "archivePath": archive,
                "destinationPath": destination,
                "overwrite": "rename",
                "tzapAllowDegraded": true,
            }))
            .unwrap();
            let job = start_extract_internal(request, &registry).unwrap();
            let (poll, events) = wait_for_job_terminal(&registry, &job.job_id);
            assert_eq!(poll.status, JobStatusDto::Completed, "{}: {events:?}", destination.display());
            assert_eq!(fs::read(destination.join(renamed)).unwrap(), b"archived file");
        };

        for (name, conflict, renamed) in
            [("file-collision", "sources/README.md", "sources/README 2.md"), ("folder-collision", "sources", "sources 2/README.md")]
        {
            let destination = workspace.join(name);
            let existing = destination.join(conflict);
            fs::create_dir_all(existing.parent().unwrap()).unwrap();
            fs::write(&existing, b"existing file").unwrap();
            extract_with_rename(&destination, renamed);
            assert_eq!(fs::read(existing).unwrap(), b"existing file");
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let destination = workspace.join("dangling-links");
            fs::create_dir_all(destination.join("sources")).unwrap();
            let original = destination.join("sources/README.md");
            let first_candidate = destination.join("sources/README 2.md");
            symlink("missing", &original).unwrap();
            symlink("also-missing", &first_candidate).unwrap();
            extract_with_rename(&destination, "sources/README 3.md");
            assert_eq!(fs::read_link(original).unwrap(), PathBuf::from("missing"));
            assert_eq!(fs::read_link(first_candidate).unwrap(), PathBuf::from("also-missing"));
        }
        let _ = fs::remove_dir_all(&workspace);
    }
}

/// First-run checklist describing which shell integrations still need the
/// user's approval, and where to go to grant it.
#[tauri::command]
pub fn shell_integration_setup() -> crate::dto::ShellIntegrationSetupDto {
    crate::platform::shell_integration_setup()
}

/// Open the settings pane that holds the shell-integration switches.
///
#[tauri::command]
pub fn open_shell_integration_settings(target: Option<crate::dto::ShellIntegrationSettingsTarget>) -> Result<(), String> {
    crate::platform::open_shell_integration_settings(target)
}

#[tauri::command]
pub async fn macos_finder_integration(action: crate::dto::FinderIntegrationAction) -> Result<crate::dto::FinderIntegrationDto, String> {
    tauri::async_runtime::spawn_blocking(move || crate::platform::macos_finder_integration(action))
        .await
        .map_err(|_| "Finder integration operation did not complete".to_owned())?
}

#[tauri::command]
pub fn windows_shell_integration_status() -> Result<crate::dto::WindowsShellIntegrationStatusDto, String> {
    crate::platform::windows_shell_integration_status()
}

#[tauri::command]
pub fn enable_windows_shell_integration(take_over: bool) -> Result<crate::dto::WindowsShellIntegrationStatusDto, String> {
    crate::platform::enable_windows_shell_integration(take_over)
}

#[tauri::command]
pub fn disable_windows_shell_integration(restore_previous: bool) -> Result<crate::dto::WindowsShellIntegrationStatusDto, String> {
    crate::platform::disable_windows_shell_integration(restore_previous)
}
