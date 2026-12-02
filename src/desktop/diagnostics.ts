import {
  fetchDiagnosticLogInfo,
  recordDiagnosticEvent,
} from "../api/commands";
import type { DiagnosticLogInfoDto } from "../api/types";
import type { DiagnosticEvent, DiagnosticRecorder } from "../app/diagnostics";
import { isDesktopRuntime as defaultIsDesktopRuntime } from "./runtime";

export type DesktopDiagnosticRecorderOptions = Readonly<{
  isDesktopRuntime?: () => boolean;
  write?: (event: DiagnosticEvent) => Promise<void>;
}>;

export function createDesktopDiagnosticRecorder(
  options: DesktopDiagnosticRecorderOptions = {},
): DiagnosticRecorder {
  const isDesktopRuntime = options.isDesktopRuntime ?? defaultIsDesktopRuntime;
  const write = options.write ?? persistDiagnosticEvent;
  return Object.freeze({
    record(event) {
      if (!isDesktopRuntime()) return;
      void write(event).catch(() => {
        // Diagnostics must never disrupt the workflow being diagnosed.
      });
    },
  });
}

export async function persistDiagnosticEvent(event: DiagnosticEvent): Promise<void> {
  await recordDiagnosticEvent({
    scope: event.scope,
    name: event.name,
    fields: { ...event.fields },
  });
}

export function diagnosticErrorFields(error: unknown): Readonly<Record<string, string>> {
  const candidate = typeof error === "object" && error !== null
    ? error as { name?: unknown; message?: unknown; stack?: unknown }
    : null;
  const errorName = candidate && typeof candidate.name === "string"
    ? candidate.name
    : error instanceof Error
      ? error.name
      : typeof error === "string"
        ? "NativeError"
        : "UnknownError";
  const errorMessage = candidate && typeof candidate.message === "string"
    ? candidate.message
    : error instanceof Error
      ? error.message
      : typeof error === "string"
        ? error
        : "Unknown error";
  const sourceStack = candidate && typeof candidate.stack === "string"
    ? candidate.stack
    : error instanceof Error && typeof error.stack === "string"
      ? error.stack
      : new Error("Diagnostic call site").stack ?? "";

  return Object.freeze({
    errorName: sanitizeDiagnosticText(errorName, 160),
    errorMessage: sanitizeDiagnosticText(errorMessage, 1200),
    errorStack: sanitizeDiagnosticStack(sourceStack),
  });
}

function sanitizeDiagnosticStack(stack: string): string {
  return stack
    .split("\n")
    .slice(0, 12)
    .map((line) => sanitizeDiagnosticText(line, 500))
    .join("\n")
    .slice(0, 4000);
}

function sanitizeDiagnosticText(value: string, maxLength: number): string {
  return value
    .replace(/(?:file:\/\/)?(?:\/Users\/[^/\s()]+|\/home\/[^/\s()]+)\/[^\s()]*?([^/\s():]+:\d+:\d+)/g, "$1")
    .replace(/(?:file:\/\/)?(?:\/Users\/[^/\s()]+|\/home\/[^/\s()]+)\/[^\s()]+/g, "<local-path>")
    .replace(/[A-Za-z]:\\Users\\[^\\\s()]+\\[^\s()]*?([^\\\s():]+:\d+:\d+)/g, "$1")
    .replace(/[A-Za-z]:\\Users\\[^\\\s()]+\\[^\s()]+/g, "<local-path>")
    .slice(0, maxLength);
}

export async function readDiagnosticLogInfo(): Promise<DiagnosticLogInfoDto | null> {
  if (!defaultIsDesktopRuntime()) return null;
  return fetchDiagnosticLogInfo();
}
