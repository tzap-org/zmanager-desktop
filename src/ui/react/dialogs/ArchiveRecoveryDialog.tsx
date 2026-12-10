import { useState } from "react";

import type { ZManagerDialogSnapshot } from "../../../app/display/dialogSnapshots";
import { Button } from "../../components/ui/button";
import { Input } from "../../components/ui/input";
import { useZManagerActions } from "../AppProviders";
import { DesktopDialog } from "./DesktopDialog";

export function ArchiveRecoveryDialog({ dialog }: Readonly<{
  dialog: Extract<ZManagerDialogSnapshot, { kind: "archiveRecovery" }>;
}>) {
  const { handleDialogIntent } = useZManagerActions();
  const [password, setPassword] = useState("");
  const [preferFileRecovery, setPreferFileRecovery] = useState(false);
  const canSalvage = dialog.inspection?.canSalvage !== false;
  const recoverFiles = preferFileRecovery && canSalvage;
  const close = () => handleDialogIntent({ type: "closeCurrent" });

  return (
    <DesktopDialog
      titleId="archive-recovery-title"
      widthClassName="w-[min(540px,calc(100vw-48px))]"
      onEscape={close}
      header={<h2 id="archive-recovery-title" className="text-lg font-semibold">Repair archive</h2>}
      content={
        <form id="archive-recovery-form" className="grid gap-4 text-sm" onSubmit={(event) => {
          event.preventDefault();
          handleDialogIntent({ type: "submitRecovery", operation: recoverFiles ? "salvage" : "repair", password });
        }}>
          <div className="grid gap-1">
            <span className="font-medium">TZAP archive or volume</span>
            <span className="break-all">{dialog.archivePath || "Choose any surviving volume. Matching volumes in the same folder are found automatically."}</span>
            <Button className="justify-self-start" type="button" variant="dialog" onClick={() => handleDialogIntent({ type: "browseRecoveryArchive" })}>
              Choose archive…
            </Button>
          </div>
          {dialog.inspection?.expectedVolumes != null && dialog.inspection.expectedVolumes > 1 && (
            <p role="status">
              Found {dialog.inspection.presentVolumes} of {dialog.inspection.expectedVolumes} volumes.
              {dialog.inspection.missingVolumeIndices.length > 0 && (
                <> Missing volume indexes {dialog.inspection.missingVolumeIndices.join(", ")}.</>
              )}
            </p>
          )}
          <label className="grid gap-1">
            <span className="font-medium">{(recoverFiles || dialog.inspection?.passwordRequired) ? "Archive password" : "Archive password (if required)"}</span>
            <Input type="password" value={password} onChange={(event) => setPassword(event.currentTarget.value)} autoComplete="off" />
          </label>
          <p>{recoverFiles
            ? "Recover files that pass integrity checks. Some files may be skipped."
            : "ZManager verifies the complete archive before saving the repaired copy."}</p>
          {!recoverFiles && (
            <div className="grid gap-1">
              <span className="break-all">{dialog.outputPath || "Save a separate .fixed copy beside the original."}</span>
              <Button className="justify-self-start" type="button" variant="dialog" onClick={() => handleDialogIntent({ type: "browseRepairOutput" })}>
                Change output…
              </Button>
            </div>
          )}
          {recoverFiles && (
            <div className="grid gap-1">
              <span className="break-all">{dialog.destination || "Choose where to save the recovered files."}</span>
              <Button className="justify-self-start" type="button" variant="dialog" onClick={() => handleDialogIntent({ type: "browseRecoveryDestination" })}>
                Choose destination…
              </Button>
            </div>
          )}
          {canSalvage ? (
            <Button className="justify-self-start" type="button" variant="ghost" onClick={() => setPreferFileRecovery(!recoverFiles)}>
              {recoverFiles ? "Back to archive repair" : "Recover readable files instead"}
            </Button>
          ) : (
            <p className="text-muted-foreground">File recovery requires a password-protected TZAP archive.</p>
          )}
          {dialog.error && <p role="alert">{dialog.error}</p>}
        </form>
      }
      footer={<div className="flex justify-end gap-2">
        <Button type="button" variant="dialog" onClick={close}>Close</Button>
        <Button type="submit" variant="dialogPrimary" form="archive-recovery-form" disabled={dialog.submitting || !dialog.archivePath || ((recoverFiles || dialog.inspection?.passwordRequired) && !password) || (recoverFiles && !dialog.destination)}>
          {recoverFiles ? "Recover files" : "Repair"}
        </Button>
      </div>}
    />
  );
}
