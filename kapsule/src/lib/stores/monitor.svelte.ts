/**
 * stores/monitor.svelte.ts — Live container changes and stats pushed from Rust.
 *
 * `watchEngine()` subscribes to the backend monitor (see monitor.rs). Views
 * react to `monitor.revision` (containers) or `monitor.imageRevision` (images)
 * to refetch, and read live CPU/RAM figures from `monitor.stats`.
 */
import { Channel, invoke } from "@tauri-apps/api/core";
import type { VesselStats } from "$lib/types";

type MonitorEvent =
  | { kind: "connected" }
  | { kind: "disconnected"; reason: string }
  | { kind: "changed"; id: string; action: string; name: string | null; time: number | null }
  | { kind: "images_changed"; action: string }
  | { kind: "stats"; stats: Record<string, VesselStats> };

/** Actions after which a container no longer has meaningful stats. */
const ENDED = new Set(["die", "died", "destroy", "remove"]);

export const monitor = $state({
  /** False while the engine is unreachable; the backend keeps retrying. */
  connected: false,
  disconnectReason: null as string | null,
  /** Bumped whenever the vessel list may have changed. */
  revision: 0,
  /** Bumped whenever the local image list may have changed. */
  imageRevision: 0,
  /** Latest sample per running container, keyed by container ID. */
  stats: {} as Record<string, VesselStats>,
});

// Only the newest subscription may update state
let subscription = 0;

/** Start (or restart, after an engine switch) following the active engine. */
export async function watchEngine(): Promise<void> {
  const current = ++subscription;
  monitor.stats = {};

  const channel = new Channel<MonitorEvent>();
  channel.onmessage = (event) => {
    if (current !== subscription) return;
    switch (event.kind) {
      case "connected":
        monitor.connected = true;
        monitor.disconnectReason = null;
        monitor.revision++;
        monitor.imageRevision++;
        break;
      case "disconnected":
        monitor.connected = false;
        monitor.disconnectReason = event.reason;
        monitor.stats = {};
        break;
      case "changed":
        if (ENDED.has(event.action)) delete monitor.stats[event.id];
        monitor.revision++;
        break;
      case "images_changed":
        monitor.imageRevision++;
        break;
      case "stats":
        Object.assign(monitor.stats, event.stats);
        break;
    }
  };

  try {
    await invoke("watch_engine", { onEvent: channel });
  } catch (err) {
    console.error("Failed to start the engine monitor:", err);
  }
}
