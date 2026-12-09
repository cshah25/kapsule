/**
 * types.ts — Shared TypeScript types for Kapsule.
 *
 * Single source of truth for data structures passed between
 * the Tauri backend and the Svelte frontend.
 */

export type VesselStatus = "running" | "paused" | "restarting" | "stopped" | "error";

export interface VesselInfo {
  id: string;
  name: string;
  image: string;
  status: VesselStatus;
  cpu_percent: number;
  mem_used_mb: number;
  mem_limit_mb: number;
  ports: PublishedPort[];
}

/** Live resource usage of a running vessel, pushed by the engine monitor. */
export interface VesselStats {
  cpu_percent: number;
  mem_used_mb: number;
  mem_limit_mb: number;
}

export interface PublishedPort {
  host_port: number;
  container_port: number;
  /** Bound on all interfaces (reachable from the LAN), not just loopback. */
  exposed_lan: boolean;
}

/** What the terminal overlay shows: a read-only log follow, or an interactive shell. */
export type TerminalMode = "logs" | "shell";

/** An image stored by the engine (see images.rs). */
export interface LocalImage {
  id: string;
  /** `repo:tag` references; empty for a dangling image. */
  tags: string[];
  /** Bytes on disk, including layers shared with other images. */
  size: number;
  /** Unix seconds. */
  created: number;
  /** Names of vessels created from this image. */
  used_by: string[];
}
