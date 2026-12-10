use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::State;
use zmanager_core::engine::tzap::{
    RecoveryErrorKind, TzapError, TzapRepairRequest, TzapSalvageReport, TzapX509TrustOptions, inspect_tzap_salvage, repair_tzap, salvage_tzap_extract,
    summarize_tzap_public_metadata,
};

use crate::commands::{ensure_non_empty_path, map_io_error, subscription_error};
use crate::error::CommandErrorDto;
use crate::job_dto::{
    AcceptedJobOriginDto, JobActionKindDto, JobArtifactKindDto, JobAvailableActionDto, JobEventDto, JobEventKindDto, JobKindDto, JobOutputArtifactDto,
    JobRetryDescriptorDto, JobTerminalSummaryDto, StartJobResponseDto,
};
use crate::job_registry::JobRegistry;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum RecoveryOperation {
    Repair { output_path: Option<String> },
    Salvage { destination_path: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TzapRecoveryRequest {
    archive_path: String,
    password: Option<String>,
    #[serde(flatten)]
    operation: RecoveryOperation,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TzapRecoveryInspection {
    present_volumes: Option<usize>,
    expected_volumes: Option<usize>,
    missing_volume_indices: Vec<usize>,
    password_required: bool,
    can_salvage: bool,
}

#[tauri::command(async)]
pub(crate) fn inspect_tzap_recovery(archive_path: String) -> Result<TzapRecoveryInspection, CommandErrorDto> {
    let archive_path = ensure_non_empty_path(archive_path, "archivePath")?;
    match summarize_tzap_public_metadata(&archive_path) {
        Ok(metadata) => Ok(TzapRecoveryInspection {
            present_volumes: Some(metadata.present_volume_count),
            expected_volumes: Some(metadata.expected_volume_count),
            missing_volume_indices: metadata.missing_volume_indices,
            password_required: metadata.format.password_required,
            can_salvage: metadata.format.salvage_eligibility.can_attempt(),
        }),
        Err(_) => Ok(TzapRecoveryInspection {
            present_volumes: None,
            expected_volumes: None,
            missing_volume_indices: Vec::new(),
            password_required: false,
            can_salvage: inspect_tzap_salvage(&archive_path).can_attempt(),
        }),
    }
}

#[tauri::command]
pub(crate) fn start_tzap_recovery(request: TzapRecoveryRequest, registry: State<'_, JobRegistry>) -> Result<StartJobResponseDto, CommandErrorDto> {
    start_recovery(request, &registry)
}

fn start_recovery(request: TzapRecoveryRequest, registry: &JobRegistry) -> Result<StartJobResponseDto, CommandErrorDto> {
    let source = PathBuf::from(ensure_non_empty_path(request.archive_path, "archivePath")?);
    if !is_tzap_path(&source) {
        return Err(CommandErrorDto::unsupported_format("Archive recovery is available for TZAP archives."));
    }
    let (kind, output) = match request.operation {
        RecoveryOperation::Repair { output_path } => {
            let output = output_path.map(|path| ensure_non_empty_path(path, "outputPath").map(PathBuf::from)).transpose()?;
            if output.as_deref().is_some_and(|path| !is_tzap_path(path)) {
                return Err(CommandErrorDto::invalid_request("The repaired archive name must end in .tzap."));
            }
            (JobKindDto::TzapRepair, output)
        }
        RecoveryOperation::Salvage { destination_path } => {
            (JobKindDto::TzapSalvage, Some(PathBuf::from(ensure_non_empty_path(destination_path, "destinationPath")?)))
        }
    };
    let (accepted, _) = registry.try_accept_job(kind, AcceptedJobOriginDto::MainWindow).map_err(subscription_error)?;
    let job = accepted.job;
    let job_id = job.job_id.clone();
    let registry = registry.clone();
    std::thread::spawn(move || {
        let mut started = JobEventDto::new(JobEventKindDto::Started);
        started.job_kind = Some(kind);
        registry.emit_direct_event(&job_id, started);
        let password = request.password.as_deref().filter(|password| !password.is_empty());
        let result = match (kind, output.as_deref()) {
            (JobKindDto::TzapSalvage, Some(destination)) => match salvage_tzap_extract(&source, destination, password, Default::default()) {
                Ok(report) if report.failed => {
                    let retry = report.retry_destination.then(|| salvage_destination_retry(&source));
                    let mut error = CommandErrorDto::operation_failed(if retry.is_some() {
                        "No files could be written to this folder. Choose a different destination to retry."
                    } else {
                        "No readable files could be recovered. Show details to see which files were skipped and why."
                    });
                    error.retryable = retry.is_some();
                    registry.commit_reported_failure(&job_id, kind, error, salvage_summary(report), retry);
                    return;
                }
                Ok(report) => Ok((salvage_summary(report), vec![(JobArtifactKindDto::Directory, destination.to_path_buf())])),
                Err(error) => Err(error),
            },
            _ => run_repair(&source, output.as_deref(), password),
        };
        match result {
            Ok((summary, outputs)) => {
                let (artifacts, actions) = output_actions(outputs);
                let _ = registry.configure_recovery_facts(&job_id, None, artifacts, actions);
                let _ = registry.commit_completed(&job_id, kind, summary);
            }
            Err(error) => {
                let recovery_kind = error.recovery_kind();
                let can_salvage = kind == JobKindDto::TzapRepair && recovery_kind.offers_salvage(|| inspect_tzap_salvage(&source));
                let retry_salvage_destination =
                    kind == JobKindDto::TzapSalvage && matches!((&error, &output), (TzapError::Io { path, .. }, Some(destination)) if path == destination);
                let mut error = map_recovery_error(error);
                let retry = if matches!(recovery_kind, RecoveryErrorKind::PasswordRequired | RecoveryErrorKind::HeaderAuthentication) {
                    let output_path = output.as_deref().map(|path| path.to_string_lossy().into_owned());
                    let (output_path, destination_path) = if kind == JobKindDto::TzapSalvage { (None, output_path) } else { (output_path, None) };
                    Some(JobRetryDescriptorDto::TzapRecoveryPassword {
                        action_id: "retry-with-password".into(),
                        archive_path: source.to_string_lossy().into_owned(),
                        output_path,
                        destination_path,
                        can_salvage,
                    })
                } else if recovery_kind == RecoveryErrorKind::UnidentifiedPrimary && kind == JobKindDto::TzapSalvage {
                    output.as_ref().map(|destination| JobRetryDescriptorDto::TzapSalvageVolume {
                        action_id: "choose-surviving-volume".into(),
                        archive_path: source.to_string_lossy().into_owned(),
                        destination_path: destination.to_string_lossy().into_owned(),
                    })
                } else if recovery_kind == RecoveryErrorKind::UnidentifiedPrimary && kind == JobKindDto::TzapRepair {
                    Some(JobRetryDescriptorDto::TzapRepairVolume {
                        action_id: "choose-surviving-volume".into(),
                        archive_path: source.to_string_lossy().into_owned(),
                        output_path: output.as_ref().map(|path| path.to_string_lossy().into_owned()),
                    })
                } else if retry_salvage_destination {
                    Some(salvage_destination_retry(&source))
                } else if can_salvage {
                    Some(JobRetryDescriptorDto::TzapRepair { action_id: "recover-readable-files".into(), archive_path: source.to_string_lossy().into_owned() })
                } else {
                    None
                };
                if let Some(retry) = retry {
                    error.retryable = true;
                    let _ = registry.configure_recovery_facts(&job_id, Some(retry), Vec::new(), Vec::new());
                }
                registry.emit_direct_event(&job_id, JobEventDto::failed_from_command_error(kind, error));
            }
        }
    });
    Ok(job)
}

type RecoveryResult = Result<(JobTerminalSummaryDto, Vec<(JobArtifactKindDto, PathBuf)>), TzapError>;

fn run_repair(source: &Path, output: Option<&Path>, password: Option<&str>) -> RecoveryResult {
    let report = repair_tzap(TzapRepairRequest {
        archive: source,
        output,
        password,
        recipient_private_key: None,
        recipient_private_key_bytes_list: None,
        x509_trust: &TzapX509TrustOptions { include_official_tzap_root: true, ..Default::default() },
    })?;
    let outputs = report.fixed_volumes.into_iter().map(|volume| (JobArtifactKindDto::Archive, volume.path)).collect::<Vec<_>>();
    Ok((JobTerminalSummaryDto { written_entries: outputs.len(), skipped_entries: None, partial: false, written_bytes: 0, warnings: Vec::new() }, outputs))
}

fn salvage_destination_retry(source: &Path) -> JobRetryDescriptorDto {
    JobRetryDescriptorDto::TzapSalvageDestination { action_id: "choose-recovery-destination".into(), archive_path: source.to_string_lossy().into_owned() }
}

fn salvage_summary(report: TzapSalvageReport) -> JobTerminalSummaryDto {
    JobTerminalSummaryDto {
        written_entries: report.restored_entries,
        skipped_entries: Some(report.skipped_entries),
        partial: !report.failed && (report.skipped_entries > 0 || !report.warnings.is_empty()),
        written_bytes: 0,
        warnings: report.warnings,
    }
}

fn output_actions(outputs: Vec<(JobArtifactKindDto, PathBuf)>) -> (Vec<JobOutputArtifactDto>, Vec<JobAvailableActionDto>) {
    outputs
        .into_iter()
        .enumerate()
        .map(|(index, (kind, path))| {
            let artifact_id = format!("recovery-output-{index}");
            let action = if kind == JobArtifactKindDto::Archive { JobActionKindDto::Reveal } else { JobActionKindDto::Open };
            (
                JobOutputArtifactDto { artifact_id: artifact_id.clone(), kind, path: path.to_string_lossy().into_owned() },
                JobAvailableActionDto { action_id: artifact_id.clone(), kind: action, artifact_id },
            )
        })
        .unzip()
}

fn is_tzap_path(path: &Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| extension.eq_ignore_ascii_case("tzap"))
}

fn map_recovery_error(error: TzapError) -> CommandErrorDto {
    match error.recovery_kind() {
        RecoveryErrorKind::PasswordRequired => CommandErrorDto::password_required("This archive requires a password.", None),
        RecoveryErrorKind::HeaderAuthentication => {
            CommandErrorDto::invalid_password("The archive password could not be verified. Check the password and try again.")
        }
        RecoveryErrorKind::RecipientKeyRequired => CommandErrorDto::unsupported_format("This archive requires a recipient key."),
        RecoveryErrorKind::UnidentifiedPrimary => {
            CommandErrorDto::operation_failed("The selected volume could not be identified. Choose a surviving volume to retry recovery.")
        }
        RecoveryErrorKind::TruncatedVolume => CommandErrorDto::operation_failed("An archive volume ended unexpectedly."),
        _ => match error {
            TzapError::Io { path, source } => map_io_error(path.to_string_lossy().into_owned(), source),
            error => CommandErrorDto::operation_failed(error.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[test]
    fn damaged_archive_job_preserves_source_and_offers_salvage() {
        let workspace = tempfile::tempdir().unwrap();
        let archive = workspace.path().join("damaged.tzap");
        let source = b"incomplete TZAP archive";
        fs::write(&archive, source).unwrap();
        let request = serde_json::from_value(serde_json::json!({
            "operation": "repair",
            "archivePath": archive,
        }))
        .unwrap();
        let registry = JobRegistry::new();
        let job = start_recovery(request, &registry).unwrap();
        let snapshot = wait_for_terminal(&registry, &job.job_id);
        assert!(!snapshot.can_cancel && !snapshot.can_pause);
        assert_eq!(snapshot.status, crate::job_dto::JobStatusDto::Failed);
        assert!(matches!(snapshot.retry_descriptor, Some(JobRetryDescriptorDto::TzapRepair { .. })), "{:?}", snapshot.latest_failure);
        assert!(snapshot.output_artifacts.is_empty());
        assert_eq!(fs::read(archive).unwrap(), source);
        assert_eq!(fs::read_dir(workspace.path()).unwrap().count(), 1);
    }
    fn wait_for_terminal(registry: &JobRegistry, job_id: &str) -> std::sync::Arc<crate::job_dto::DesktopJobSnapshotDto> {
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let snapshot = registry.current_job_snapshot(job_id).unwrap();
            if snapshot.status.is_terminal() {
                return snapshot;
            }
            assert!(Instant::now() < deadline, "recovery job did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn rebuilds_missing_volume_as_a_complete_set_and_recovers_files() {
        use crate::job_dto::JobStatusDto;
        use serde_json::json;

        let workspace = tempfile::tempdir().unwrap();
        let dir = workspace.path();
        let payload_path = dir.join("payload.txt");
        let payload = b"Keep my files readable";
        fs::write(&payload_path, payload).unwrap();
        let registry = JobRegistry::new();
        let create = serde_json::from_value(json!({
            "sources": [payload_path],
            "destinationPath": dir.join("backup.tzap"),
            "format": "tzap",
            "volumeCount": 3,
            "tzapVolumeLossTolerance": 1,
            "password": "fixture password",
            "preserveMetadata": false,
        }))
        .unwrap();
        let job = crate::commands::start_create_internal(create, &registry).unwrap();
        let created = wait_for_terminal(&registry, &job.job_id);
        assert_eq!(created.status, JobStatusDto::Completed, "{:?}", created.latest_failure);
        let source = dir.join("backup.vol000.tzap");
        let missing = dir.join("backup.vol001.tzap");
        let surviving = fs::read(&source).unwrap();
        let missing_bytes = fs::read(&missing).unwrap();
        fs::remove_file(&missing).unwrap();

        let run = |request| {
            let job = start_recovery(serde_json::from_value(request).unwrap(), &registry).unwrap();
            wait_for_terminal(&registry, &job.job_id)
        };
        let wrong_password = run(json!({
            "operation": "repair",
            "archivePath": source,
            "password": "incorrect",
        }));
        assert_eq!(wrong_password.status, JobStatusDto::Failed);
        assert_eq!(wrong_password.latest_failure.as_ref().and_then(|failure| failure.code), Some(crate::constants::COMMAND_ERROR_INVALID_PASSWORD));
        assert!(matches!(wrong_password.retry_descriptor, Some(JobRetryDescriptorDto::TzapRecoveryPassword { .. })));
        assert!(wrong_password.output_artifacts.is_empty());

        let repaired = run(json!({
            "operation": "repair",
            "archivePath": source,
            "password": "fixture password",
        }));
        assert_eq!(repaired.status, JobStatusDto::Completed, "{:?}", repaired.latest_failure);
        assert_eq!(repaired.output_artifacts.len(), 3);
        assert_eq!(fs::read(&source).unwrap(), surviving);
        assert!(!missing.exists());
        assert_eq!(fs::read(dir.join("backup.fixed.vol001.tzap")).unwrap(), missing_bytes);

        let destination = dir.join("recovered");
        let fixed = dir.join("backup.fixed.vol000.tzap");
        let wrong_password = run(json!({
            "operation": "salvage",
            "archivePath": fixed,
            "destinationPath": destination,
            "password": "incorrect",
        }));
        assert_eq!(wrong_password.status, JobStatusDto::Failed);
        assert_eq!(wrong_password.latest_failure.as_ref().and_then(|failure| failure.code), Some(crate::constants::COMMAND_ERROR_INVALID_PASSWORD));
        assert!(
            matches!(&wrong_password.retry_descriptor, Some(JobRetryDescriptorDto::TzapRecoveryPassword { destination_path: Some(path), .. }) if Path::new(path) == destination)
        );
        assert!(!destination.exists());

        let salvaged = run(json!({
            "operation": "salvage",
            "archivePath": fixed,
            "destinationPath": destination,
            "password": "fixture password",
        }));
        assert_eq!(salvaged.status, JobStatusDto::Completed, "{:?}", salvaged.latest_failure);
        assert_eq!(fs::read(destination.join("payload.txt")).unwrap(), payload);
    }
    #[test]
    fn damaged_crypto_header_offers_password_retry_and_salvage_from_readable_siblings() {
        assert_salvage_with_damaged_crypto_header(1, false);
    }

    #[test]
    fn truncated_first_crypto_header_allows_salvage_from_readable_siblings() {
        assert_salvage_with_damaged_crypto_header(0, true);
    }

    fn assert_salvage_with_damaged_crypto_header(damaged_index: usize, truncate_crypto_header: bool) {
        use crate::job_dto::JobStatusDto;
        use serde_json::json;
        use tzap_core::format::{VOLUME_HEADER_LEN, VOLUME_TRAILER_LEN};
        use tzap_core::wire::VolumeHeader;

        let workspace = tempfile::tempdir().unwrap();
        let dir = workspace.path();
        let payload = b"Recover this from a readable sibling";
        let payload_path = dir.join("payload.txt");
        fs::write(&payload_path, payload).unwrap();
        let registry = JobRegistry::new();
        let create = serde_json::from_value(json!({
            "sources": [payload_path],
            "destinationPath": dir.join("backup.tzap"),
            "format": "tzap",
            "volumeCount": 3,
            "tzapVolumeLossTolerance": 1,
            "password": "fixture password",
            "preserveMetadata": false,
        }))
        .unwrap();
        let created = crate::commands::start_create_internal(create, &registry).unwrap();
        let created = wait_for_terminal(&registry, &created.job_id);
        assert_eq!(created.status, JobStatusDto::Completed, "{:?}", created.latest_failure);

        let source = dir.join("backup.vol000.tzap");
        let damaged_volume = dir.join(format!("backup.vol{damaged_index:03}.tzap"));
        let readable_volume = dir.join("backup.vol002.tzap");
        let surviving = fs::read(&readable_volume).unwrap();
        let mut damaged = fs::read(&damaged_volume).unwrap();
        let header = VolumeHeader::parse(&damaged[..VOLUME_HEADER_LEN]).unwrap();
        let crypto_end = (header.crypto_header_offset + header.crypto_header_length) as usize;
        if truncate_crypto_header {
            // Leave the volume identity readable while removing the crypto header.
            damaged.truncate(header.crypto_header_offset as usize);
        } else {
            // Corrupt the tag and remove the terminal copy so repair cannot
            // authenticate either copy of this volume's crypto header.
            damaged[crypto_end - 1] ^= 1;
            damaged.truncate(crypto_end);
            damaged.resize(crypto_end.max(VOLUME_HEADER_LEN + VOLUME_TRAILER_LEN), 0);
        }
        fs::write(&damaged_volume, &damaged).unwrap();

        let run = |request| {
            let job = start_recovery(serde_json::from_value(request).unwrap(), &registry).unwrap();
            wait_for_terminal(&registry, &job.job_id)
        };
        if truncate_crypto_header {
            let repaired = run(json!({
                "operation": "repair",
                "archivePath": readable_volume,
                "password": "fixture password",
            }));
            assert_eq!(repaired.status, JobStatusDto::Completed, "{:?}", repaired.latest_failure);
            assert_eq!(repaired.output_artifacts.len(), 3);
        } else {
            let rejected = run(json!({
                "operation": "repair",
                "archivePath": source,
                "password": "incorrect password",
            }));
            assert_eq!(rejected.status, JobStatusDto::Failed, "{:?}", rejected.latest_failure);
            assert_eq!(rejected.latest_failure.as_ref().and_then(|failure| failure.code), Some(crate::constants::COMMAND_ERROR_INVALID_PASSWORD));
            assert!(matches!(&rejected.retry_descriptor, Some(JobRetryDescriptorDto::TzapRecoveryPassword { can_salvage: true, destination_path: None, .. })));
            assert!(rejected.output_artifacts.is_empty());
        }

        let destination = dir.join("recovered");
        if truncate_crypto_header {
            let needs_password = run(json!({
                "operation": "salvage",
                "archivePath": source,
                "destinationPath": destination,
            }));
            assert!(matches!(&needs_password.retry_descriptor, Some(JobRetryDescriptorDto::TzapRecoveryPassword { destination_path: Some(_), .. })));
        }
        let salvaged = run(json!({
            "operation": "salvage",
            "archivePath": source,
            "destinationPath": destination,
            "password": "fixture password",
        }));
        assert_eq!(salvaged.status, JobStatusDto::Completed, "{:?}", salvaged.latest_failure);
        assert_eq!(fs::read(destination.join("payload.txt")).unwrap(), payload);
        assert_eq!(fs::read(&readable_volume).unwrap(), surviving);
        assert_eq!(fs::read(&damaged_volume).unwrap(), damaged);
        assert!(salvaged.terminal_summary.as_ref().unwrap().warnings.iter().any(|warning| warning.starts_with("Skipped volume ")));

        if truncate_crypto_header {
            let collision = run(json!({
                "operation": "salvage",
                "archivePath": source,
                "destinationPath": destination,
                "password": "fixture password",
            }));
            assert_eq!(collision.status, JobStatusDto::Failed, "{:?}", collision.latest_failure);
            assert!(matches!(collision.retry_descriptor, Some(JobRetryDescriptorDto::TzapSalvageDestination { .. })));
            let summary = collision.terminal_summary.as_ref().unwrap();
            assert_eq!(summary.skipped_entries, Some(1));
            assert!(summary.warnings.iter().any(|warning| warning.contains("payload.txt") && warning.contains("overwrite")));
            assert_eq!(fs::read(destination.join("payload.txt")).unwrap(), payload);
            let replacement = dir.join("recovered-after-collision");
            let retried = run(json!({
                "operation": "salvage",
                "archivePath": source,
                "destinationPath": replacement,
                "password": "fixture password",
            }));
            assert_eq!(retried.status, JobStatusDto::Completed, "{:?}", retried.latest_failure);
            assert_eq!(fs::read(replacement.join("payload.txt")).unwrap(), payload);
        }

        if !truncate_crypto_header {
            // Losing the entire volume identity requires an explicit new selection.
            fs::write(&damaged_volume, &damaged[..VOLUME_HEADER_LEN / 2]).unwrap();
            let requested_output = dir.join("chosen.tzap");
            let rejected_repair = run(json!({
                "operation": "repair",
                "archivePath": damaged_volume,
                "outputPath": requested_output,
                "password": "fixture password",
            }));
            assert_eq!(rejected_repair.status, JobStatusDto::Failed);
            assert!(matches!(
                &rejected_repair.retry_descriptor,
                Some(JobRetryDescriptorDto::TzapRepairVolume { output_path: Some(path), .. }) if Path::new(path) == requested_output
            ));
            let repaired = run(json!({
                "operation": "repair",
                "archivePath": readable_volume,
                "outputPath": requested_output,
                "password": "fixture password",
            }));
            assert_eq!(repaired.status, JobStatusDto::Completed, "{:?}", repaired.latest_failure);
            assert_eq!(repaired.output_artifacts.len(), 3);
            assert!(dir.join("chosen.vol001.tzap").is_file());

            let destination = dir.join("recovered-after-selection");
            let failed = run(json!({
                "operation": "salvage",
                "archivePath": damaged_volume,
                "destinationPath": destination,
                "password": "fixture password",
            }));
            assert_eq!(failed.status, JobStatusDto::Failed);
            assert!(matches!(
                &failed.retry_descriptor,
                Some(JobRetryDescriptorDto::TzapSalvageVolume { destination_path, .. }) if Path::new(destination_path) == destination
            ));
            let retried = run(json!({
                "operation": "salvage",
                "archivePath": readable_volume,
                "destinationPath": destination,
                "password": "fixture password",
            }));
            assert_eq!(retried.status, JobStatusDto::Completed, "{:?}", retried.latest_failure);
            assert_eq!(fs::read(destination.join("payload.txt")).unwrap(), payload);
        }
    }

    #[test]
    fn known_plaintext_archive_does_not_offer_salvage() {
        let workspace = tempfile::tempdir().unwrap();
        let archive = workspace.path().join("plain.tzap");
        let payload = workspace.path().join("payload.txt");
        fs::write(&payload, b"plain archive fixture").unwrap();
        let registry = JobRegistry::new();
        let create = serde_json::from_value(serde_json::json!({
            "sources": [payload],
            "destinationPath": archive,
            "format": "tzap",
            "volumeCount": 3,
            "tzapVolumeLossTolerance": 1,
            "preserveMetadata": false,
        }))
        .unwrap();
        let job = crate::commands::start_create_internal(create, &registry).unwrap();
        let snapshot = wait_for_terminal(&registry, &job.job_id);
        assert_eq!(snapshot.status, crate::job_dto::JobStatusDto::Completed, "{:?}", snapshot.latest_failure);
        let primary = workspace.path().join("plain.vol000.tzap");
        let inspect = || inspect_tzap_recovery(primary.to_string_lossy().into_owned()).unwrap();
        assert!(!inspect().can_salvage);
        for name in ["plain.vol000.tzap", "plain.vol001.tzap"] {
            let volume = workspace.path().join(name);
            fs::OpenOptions::new().write(true).open(volume).unwrap().set_len(tzap_core::format::VOLUME_HEADER_LEN as u64).unwrap();
        }
        let inspection = inspect();
        assert_eq!(inspection.expected_volumes, None);
        assert!(!inspection.can_salvage);
    }
}
