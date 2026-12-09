/**
 * types.ts — Types shared between the Tauri backend and the Svelte frontend.
 *
 * Everything crossing the IPC boundary is generated from the Rust structs by
 * ts-rs into ./bindings (run `cargo test` in src-tauri after changing them).
 * This file re-exports those and adds the few frontend-only types.
 */

export type { CreateVesselPayload } from "./bindings/CreateVesselPayload";
export type { Engine } from "./bindings/Engine";
export type { EngineStatus } from "./bindings/EngineStatus";
export type { EnvVar } from "./bindings/EnvVar";
export type { ErrorKind } from "./bindings/ErrorKind";
export type { ExecExit } from "./bindings/ExecExit";
export type { KapsuleError } from "./bindings/KapsuleError";
export type { LocalImage } from "./bindings/LocalImage";
export type { MonitorEvent } from "./bindings/MonitorEvent";
export type { MountMapping } from "./bindings/MountMapping";
export type { PortMapping } from "./bindings/PortMapping";
export type { PruneReport } from "./bindings/PruneReport";
export type { PublishedPort } from "./bindings/PublishedPort";
export type { PullProgress } from "./bindings/PullProgress";
export type { SearchResult } from "./bindings/SearchResult";
export type { VesselInfo } from "./bindings/VesselInfo";
export type { VesselStats } from "./bindings/VesselStats";
export type { VesselStatus } from "./bindings/VesselStatus";

/** What the terminal overlay shows: a read-only log follow, or an interactive shell. */
export type TerminalMode = "logs" | "shell";
