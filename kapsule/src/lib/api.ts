/**
 * api.ts — Typed wrappers for every Tauri command.
 *
 * The only place command names and argument shapes appear. Argument and
 * result types come from `$lib/bindings`, generated from the Rust structs by
 * ts-rs (`cargo test`), so a field renamed in Rust breaks `npm run check`
 * instead of failing at runtime.
 *
 * Every wrapper rejects with a `CommandError` carrying the backend's
 * `ErrorKind`, so callers can branch on `err.kind` rather than on message text.
 */
import { Channel, invoke } from "@tauri-apps/api/core";
import type {
  CreateVesselPayload,
  Engine,
  EngineStatus,
  ErrorKind,
  ExecExit,
  KapsuleError,
  LocalImage,
  MonitorEvent,
  PruneReport,
  PullProgress,
  SearchResult,
  VesselInfo,
} from "$lib/types";

/** A failed command. `String(err)` and template literals give the message alone. */
export class CommandError extends Error {
  readonly kind: ErrorKind | "unknown";

  constructor(kind: ErrorKind | "unknown", message: string) {
    super(message);
    this.name = "CommandError";
    this.kind = kind;
  }

  override toString(): string {
    return this.message;
  }
}

function isKapsuleError(value: unknown): value is KapsuleError {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof (value as KapsuleError).kind === "string" &&
    typeof (value as KapsuleError).message === "string"
  );
}

/** Normalise anything a command can reject with. Tauri itself rejects with a
 *  plain string for framework failures (unknown command, bad arguments). */
export function toCommandError(err: unknown): CommandError {
  if (err instanceof CommandError) return err;
  if (isKapsuleError(err)) return new CommandError(err.kind, err.message);
  return new CommandError("unknown", err instanceof Error ? err.message : String(err));
}

/** True when `err` is a command failure of the given kind. */
export function isErrorKind(err: unknown, kind: ErrorKind): boolean {
  return toCommandError(err).kind === kind;
}

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (err) {
    throw toCommandError(err);
  }
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

export const getEngineStatus = () => call<EngineStatus>("get_engine_status");
export const setEngine = (engine: Engine) => call<void>("set_engine", { engine });
export const watchEngine = (onEvent: Channel<MonitorEvent>) => call<void>("watch_engine", { onEvent });

// ---------------------------------------------------------------------------
// Vessels
// ---------------------------------------------------------------------------

export const listVessels = () => call<VesselInfo[]>("list_vessels");
export const createVessel = (payload: CreateVesselPayload) => call<void>("create_vessel", { payload });
export const startVessel = (id: string) => call<void>("start_vessel", { id });
export const resumeVessel = (id: string) => call<void>("resume_vessel", { id });
export const stopVessel = (id: string) => call<void>("stop_vessel", { id });
/** Resolves to a warning when the vessel was removed but its home directory wasn't. */
export const deleteVessel = (id: string) => call<string | null>("delete_vessel", { id });
export const getVesselsRoot = () => call<string | null>("get_vessels_root");

export const streamVesselLogs = (id: string, onMessage: Channel<string>) =>
  call<void>("stream_vessel_logs", { id, onMessage });
export const stopVesselLogs = () => call<void>("stop_vessel_logs");

// ---------------------------------------------------------------------------
// Shell sessions
// ---------------------------------------------------------------------------

/** Resolves to the session ID. Output arrives on `onOutput` as raw PTY bytes. */
export const openExec = (
  id: string,
  cols: number,
  rows: number,
  onOutput: Channel<ArrayBuffer>,
  onExit: Channel<ExecExit>,
) => call<string>("open_exec", { id, cols, rows, onOutput, onExit });
export const writeExec = (session: string, data: string) => call<void>("write_exec", { session, data });
export const resizeExec = (session: string, cols: number, rows: number) =>
  call<void>("resize_exec", { session, cols, rows });
export const closeExec = (session: string) => call<void>("close_exec", { session });

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------

/** `repo:tag` references of local images, for the wizard's picker. */
export const listLocalImageTags = () => call<string[]>("list_local_images");
export const listImages = () => call<LocalImage[]>("list_images");
export const removeImage = (id: string) => call<void>("remove_image", { id });
export const pruneImages = (all: boolean) => call<PruneReport>("prune_images", { all });
export const imagesDiskUsage = () => call<number | null>("images_disk_usage");

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

export const searchImages = (query: string) => call<SearchResult[]>("search_images", { query });
export const getImageTags = (image: string) => call<string[]>("get_image_tags", { image });
export const pullImage = (image: string, onMessage: Channel<PullProgress>) =>
  call<void>("pull_image", { image, onMessage });
