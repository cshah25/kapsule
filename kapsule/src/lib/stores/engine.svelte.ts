/**
 * stores/engine.svelte.ts — Container engine state.
 *
 * Wraps the `get_engine_status` and `set_engine` commands. Read reactively
 * from components as `engine.status`, `engine.active`, `engine.loading`.
 */
import * as api from "$lib/api";
import type { Engine, EngineStatus } from "$lib/types";

class EngineState {
  /** Full status from the last detection; null until the first one finishes. */
  status = $state<EngineStatus | null>(null);
  loading = $state(true);
  error = $state<string | null>(null);
  /** The engine the backend is using, if any. */
  active = $derived<Engine | null>(this.status?.active_engine ?? null);
}

export const engine = new EngineState();

/** Run engine auto-detection. Called once from the root layout, and on Retry. */
export async function detectEngines(): Promise<void> {
  engine.loading = true;
  engine.error = null;
  try {
    engine.status = await api.getEngineStatus();
  } catch (err) {
    engine.error = String(err);
  } finally {
    engine.loading = false;
  }
}

/** Switch the active engine in the backend and here.
 *  Returns an error message if the switch fails, or null on success. */
export async function switchEngine(next: Engine): Promise<string | null> {
  try {
    await api.setEngine(next);
    if (engine.status) engine.status = { ...engine.status, active_engine: next };
    return null;
  } catch (err) {
    return String(err);
  }
}
