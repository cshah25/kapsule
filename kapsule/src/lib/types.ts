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
