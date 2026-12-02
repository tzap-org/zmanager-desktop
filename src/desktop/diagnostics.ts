import {
  fetchDiagnosticLogInfo,
  fetchDiagnosticLogTail,
  recordDiagnosticEvent,
} from "../api/commands";
import type { DiagnosticLogInfoDto, DiagnosticLogTailDto } from "../api/types";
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
    ...(event.level ? { level: event.level } : {}),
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
  const sourceStack = errorStackWithCauses(error);

  return Object.freeze({
    errorName: sanitizeDiagnosticText(errorName, 160),
    errorMessage: sanitizeDiagnosticText(errorMessage, 1200),
    errorStack: sanitizeDiagnosticStack(sourceStack),
  });
}

export function installGlobalErrorDiagnostics(
  diagnostics: DiagnosticRecorder,
  target: Pick<Window, "addEventListener" | "removeEventListener"> = window,
): () => void {
  const onError = (event: Event) => {
    const errorEvent = event as ErrorEvent;
    diagnostics.record({
      level: "error",
      scope: "runtime",
      name: "uncaughtError",
      fields: {
        ...diagnosticErrorFields(errorEvent.error ?? errorEvent.message),
        source: sanitizeErrorSource(errorEvent.filename),
        line: errorEvent.lineno,
        column: errorEvent.colno,
      },
    });
  };
  const onUnhandledRejection = (event: Event) => {
    const rejectionEvent = event as PromiseRejectionEvent;
    diagnostics.record({
      level: "error",
      scope: "runtime",
      name: "unhandledRejection",
      fields: diagnosticErrorFields(rejectionEvent.reason),
    });
  };
  target.addEventListener("error", onError);
  target.addEventListener("unhandledrejection", onUnhandledRejection);
  return () => {
    target.removeEventListener("error", onError);
    target.removeEventListener("unhandledrejection", onUnhandledRejection);
  };
}

function sanitizeErrorSource(filename: string | undefined): string {
  if (!filename) return "unknown";
  const leaf = filename.split(/[\\/]/).filter(Boolean).at(-1) ?? filename;
  return sanitizeDiagnosticText(leaf, 256);
}

export async function readDiagnosticLogTail(): Promise<DiagnosticLogTailDto | null> {
  if (!defaultIsDesktopRuntime()) return null;
  return fetchDiagnosticLogTail();
}

export function formatDiagnosticLogTail(entries: readonly string[]): string {
  return entries.map((line) => {
    try {
      const event = JSON.parse(line) as {
        timestampUnixMs?: unknown;
        level?: unknown;
        scope?: unknown;
        name?: unknown;
        processId?: unknown;
        sequence?: unknown;
        fields?: unknown;
      };
      const timestamp = typeof event.timestampUnixMs === "number"
        ? new Date(event.timestampUnixMs).toISOString()
        : "time-unknown";
      const level = typeof event.level === "string" ? event.level.toUpperCase() : "INFO";
      const scope = typeof event.scope === "string" ? event.scope : "unknown";
      const name = typeof event.name === "string" ? event.name : "unknown";
      const process = typeof event.processId === "number" ? ` pid=${event.processId}` : "";
      const sequence = typeof event.sequence === "number" ? ` #${event.sequence}` : "";
      const fields = typeof event.fields === "object" && event.fields !== null
        ? JSON.stringify(event.fields, null, 2)
        : "{}";
      return `${timestamp} ${level} ${scope}.${name}${process}${sequence}\n${fields}`;
    } catch {
      return `[unparsed diagnostic event] ${line}`;
    }
  }).join("\n\n");
}

export function formatFinderExtensionLog(entries: readonly string[]): string {
  return entries.map((line) => {
    try {
      const event = JSON.parse(line) as {
        timestamp?: unknown;
        level?: unknown;
        scope?: unknown;
        name?: unknown;
        processId?: unknown;
        sequence?: unknown;
        fields?: unknown;
      };
      const timestamp = typeof event.timestamp === "string" ? event.timestamp : "time-unknown";
      const level = typeof event.level === "string" ? event.level.toUpperCase() : "INFO";
      const scope = typeof event.scope === "string" ? event.scope : "finderContextMenu";
      const name = typeof event.name === "string" ? event.name : "unknown";
      const process = typeof event.processId === "number" ? ` pid=${event.processId}` : "";
      const sequence = typeof event.sequence === "number" ? ` #${event.sequence}` : "";
      const fields = typeof event.fields === "object" && event.fields !== null
        ? JSON.stringify(event.fields, null, 2)
        : "{}";
      return `${timestamp} ${level} ${scope}.${name}${process}${sequence}\n${fields}`;
    } catch {
      return line;
    }
  }).join("\n\n");
}

function errorStackWithCauses(error: unknown): string {
  const sections: string[] = [];
  const seen = new Set<unknown>();
  let current: unknown = error;
  while (current !== null && current !== undefined && !seen.has(current) && sections.join("\n").length < 32_000) {
    seen.add(current);
    if (current instanceof Error) {
      sections.push(current.stack || `${current.name}: ${current.message}`);
      current = current.cause;
    } else if (typeof current === "object") {
      const record = current as { stack?: unknown; message?: unknown; cause?: unknown };
      const stack = typeof record.stack === "string" ? record.stack : "";
      const message = typeof record.message === "string" ? record.message : String(current);
      sections.push(stack || message);
      current = record.cause;
    } else {
      sections.push(String(current));
      current = null;
    }
  }
  return sections.join("\nCaused by:\n");
}

function sanitizeDiagnosticStack(stack: string): string {
  return stack
    .split("\n")
    .map((line) => sanitizeDiagnosticText(line, 1_000))
    .join("\n")
    .slice(0, 32_000);
}

function sanitizeDiagnosticText(value: string, maxLength: number): string {
  return value
    .replace(/(?:file:\/\/)?(?:\/Users\/[^/\s()]+|\/home\/[^/\s()]+)\/[^\s()]*?([^/\s():]+:\d+:\d+)/g, "$1")
    .replace(/(?:file:\/\/)?(?:\/Users\/[^/\s()]+|\/home\/[^/\s()]+)\/[^\s()]+/g, "<local-path>")
    .replace(/[A-Za-z]:\\Users\\[^\\\s()]+\\[^\s()]*?([^\\\s():]+:\d+:\d+)/g, "$1")
    .replace(/[A-Za-z]:\\Users\\[^\\\s()]+\\[^\s()]+/g, "<local-path>")
    .replace(/\b(password|passphrase|secret|token|authorization|api[_-]?key)\s*[:=]\s*[^\s,;]+/gi, "$1=[REDACTED]")
    .replace(/\bBearer\s+[^\s,;]+/gi, "Bearer [REDACTED]")
    .slice(0, maxLength);
}

export async function readDiagnosticLogInfo(): Promise<DiagnosticLogInfoDto | null> {
  if (!defaultIsDesktopRuntime()) return null;
  return fetchDiagnosticLogInfo();
}
