import type { StartJobResponseDto, TzapRecoveryInspection, TzapRecoveryRequest } from "../../api/types";
import type { NativeDialogOpenOptions, NativeDialogSaveOptions, NativeOpenDialogResult } from "../dialogs";
import type { ZManagerDialogSnapshot } from "../display/dialogSnapshots";

export type ArchiveRecoveryIntent =
  | Readonly<{ type: "browseRecoveryArchive" | "browseRecoveryDestination" | "browseRepairOutput" }>
  | Readonly<{ type: "submitRecovery"; operation: "repair" | "salvage"; password: string }>;

type RecoveryDialog = Extract<ZManagerDialogSnapshot, { kind: "archiveRecovery" }>;

type Options = Readonly<{
  current(): ZManagerDialogSnapshot;
  publish(dialog: RecoveryDialog): void;
  close(): void;
  choose(options: NativeDialogOpenOptions): Promise<NativeOpenDialogResult>;
  save(options: NativeDialogSaveOptions): Promise<string | null>;
  inspect(archivePath: string): Promise<TzapRecoveryInspection>;
  start(request: TzapRecoveryRequest): Promise<StartJobResponseDto>;
  handoff(job: StartJobResponseDto): Promise<void>;
  errorMessage(error: unknown): string;
  reportError(message: string): void;
}>;

const TZAP_FILTERS = [{ name: "TZAP", extensions: ["tzap"] }];

export function createArchiveRecoveryController(options: Options) {
  let selectionRevision = 0;

  async function open(candidate: string) {
    const revision = ++selectionRevision;
    const archivePath = /\.tzap$/i.test(candidate) ? candidate : "";
    const dialog = { kind: "archiveRecovery", archivePath, destination: "" } as const;
    options.publish(dialog);
    if (!archivePath) return;
    // Damaged headers can make inspection unavailable. The repair backend can
    // still recover from surviving metadata, so allow the attempt either way.
    const inspection = await options.inspect(archivePath).catch(() => undefined);
    const current = options.current();
    if (inspection && selectionRevision === revision && current.kind === "archiveRecovery" && !current.submitting) {
      options.publish({ ...current, inspection });
    }
  }

  async function handle(intent: ArchiveRecoveryIntent) {
    const dialog = options.current();
    if (dialog.kind !== "archiveRecovery" || dialog.submitting) return;
    const revision = selectionRevision;
    const afterPicker = () => {
      const current = options.current();
      return selectionRevision === revision && current.kind === "archiveRecovery" && !current.submitting ? current : null;
    };
    if (intent.type === "browseRepairOutput") {
      const selected = await options.save({ title: "Save repaired archive", filters: TZAP_FILTERS });
      const current = afterPicker();
      if (selected && current) options.publish({ ...current, outputPath: selected });
      return;
    }
    if (intent.type !== "submitRecovery") {
      const chooseArchive = intent.type === "browseRecoveryArchive";
      const selected = await options.choose(chooseArchive
        ? { title: "Choose a TZAP archive or volume", filters: TZAP_FILTERS }
        : { title: "Choose a folder for recovered files", directory: true, canCreateDirectories: true });
      const current = afterPicker();
      if (typeof selected === "string" && current) {
        if (chooseArchive) void open(selected);
        else options.publish({ ...current, destination: selected });
      }
      return;
    }
    if (!dialog.archivePath || (intent.operation === "salvage" && !dialog.destination)) return;
    const submitting = { ...dialog, submitting: true, error: undefined };
    options.publish(submitting);
    try {
      const source = { archivePath: dialog.archivePath, password: intent.password || undefined };
      const job = await options.start(intent.operation === "repair"
        ? { ...source, operation: "repair", outputPath: dialog.outputPath }
        : { ...source, operation: "salvage", destinationPath: dialog.destination });
      if (options.current() === submitting) options.close();
      await options.handoff(job);
    } catch (error) {
      if (options.current() === submitting) {
        options.publish({ ...dialog, error: options.errorMessage(error) });
      } else {
        options.reportError(options.errorMessage(error));
      }
    }
  }

  return { open, handle };
}
