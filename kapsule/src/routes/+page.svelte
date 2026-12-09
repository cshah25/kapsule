<script lang="ts">
  /**
   * +page.svelte — Dashboard (Vessels overview)
   *
   * Displays a responsive grid of VesselCards.
   */
  import type { TerminalMode, VesselInfo } from "$lib/types";
  import VesselCard from "$lib/components/VesselCard.svelte";
  import EmptyState from "$lib/components/EmptyState.svelte";
  import TerminalOverlay from "$lib/components/TerminalOverlay.svelte";
  import { engine, detectEngines } from "$lib/stores/engine.svelte";
  import { uiState } from "$lib/stores/ui.svelte";
  import { toast } from "$lib/stores/toast.svelte";
  import * as api from "$lib/api";
  import type { CommandError } from "$lib/api";
  import { monitor } from "$lib/stores/monitor.svelte";
  import { onMount, untrack } from "svelte";

  let vessels = $state<VesselInfo[]>([]);
  let isLoading = $state(true);
  let loadError = $state<CommandError | null>(null);
  let activeTerminalId = $state<string | null>(null);
  let activeTerminalName = $state<string | null>(null);
  let terminalMode = $state<TerminalMode>("logs");

  // Delete confirmation state
  let pendingDeleteId = $state<string | null>(null);
  let pendingDeleteName = $state<string | null>(null);
  let isDeleting = $state(false);

  // Each fetch takes a sequence number; only the newest one may write state.
  // A slow fetch that finishes after a Start/Stop refresh would otherwise
  // overwrite the fresh list with stale data.
  let fetchSeq = 0;

  async function fetchVessels() {
    if (!engine.active) {
      // Engine detection finished but none is selected
      if (engine.status !== null) isLoading = false;
      return;
    }
    const seq = ++fetchSeq;
    try {
      const newVessels = await api.listVessels();
      if (seq !== fetchSeq) return;
      vessels = newVessels;
      loadError = null;
    } catch (err) {
      if (seq !== fetchSeq) return;
      loadError = api.toCommandError(err);
    }
    isLoading = false;
  }

  // Events arrive in bursts (create + start, die + stop + destroy), so
  // coalesce them into one refetch
  let refetchTimer: ReturnType<typeof setTimeout> | undefined;
  function scheduleFetch() {
    clearTimeout(refetchTimer);
    refetchTimer = setTimeout(fetchVessels, 100);
  }

  // Refetch when the engine changes or the monitor reports a change.
  // No polling: the backend pushes container events as they happen.
  $effect(() => {
    void engine.active;
    void engine.status;
    void monitor.revision;
    // A disconnect refetches too, so the failure surfaces in the banner
    void monitor.connected;
    untrack(scheduleFetch);
  });

  onMount(() => {
    const handler = () => fetchVessels();
    document.addEventListener('refresh-vessels', handler);
    return () => {
      clearTimeout(refetchTimer);
      document.removeEventListener('refresh-vessels', handler);
    };
  });

  /** The vessel list with live stats from the monitor merged in. */
  const shownVessels = $derived(
    vessels.map((v) => {
      const live = v.status === "running" ? monitor.stats[v.id] : undefined;
      return live ? { ...v, ...live } : v;
    }),
  );

  // ---------------------------------------------------------------------------
  // Handlers
  // ---------------------------------------------------------------------------
  // In-flight action per vessel id (e.g. "Stopping…"). Stop can take up to the
  // engine's 10s timeout, so the card needs to show something is happening.
  let busy = $state<Record<string, string>>({});

  function nameOf(id: string): string {
    return vessels.find((v) => v.id === id)?.name || id.slice(0, 12);
  }

  async function vesselAction(
    id: string,
    action: (id: string) => Promise<void>,
    busyLabel: string,
    doneVerb: string,
    failVerb: string,
  ) {
    if (busy[id]) return;
    const name = nameOf(id);
    busy[id] = busyLabel;
    try {
      await action(id);
      toast.success(`${name} ${doneVerb}`);
      await fetchVessels();
    } catch (err) {
      toast.error(`Failed to ${failVerb} ${name}: ${err}`);
    } finally {
      delete busy[id];
    }
  }

  const handleStart = (id: string) => vesselAction(id, api.startVessel, "Starting…", "started", "start");
  const handleResume = (id: string) => vesselAction(id, api.resumeVessel, "Resuming…", "resumed", "resume");
  const handleStop = (id: string) => vesselAction(id, api.stopVessel, "Stopping…", "stopped", "stop");

  function handleDeleteRequest(id: string) {
    pendingDeleteId = id;
    pendingDeleteName = nameOf(id);
  }

  async function confirmDelete() {
    if (!pendingDeleteId) return;
    const id = pendingDeleteId;
    const name = pendingDeleteName;
    isDeleting = true;
    try {
      const warning = await api.deleteVessel(id);
      if (warning) {
        toast.error(warning);
      } else {
        toast.success(`${name} deleted`);
      }
      await fetchVessels();
    } catch (err) {
      toast.error(`Failed to delete ${name}: ${err}`);
    } finally {
      isDeleting = false;
      pendingDeleteId = null;
      pendingDeleteName = null;
    }
  }

  function cancelDelete() {
    pendingDeleteId = null;
    pendingDeleteName = null;
  }

  function openTerminal(id: string, mode: TerminalMode) {
    terminalMode = mode;
    activeTerminalId = id;
    activeTerminalName = nameOf(id);
  }

  /** Re-probe sockets (e.g. after fixing permissions or starting the daemon) without restarting the app. */
  async function retryDetection() {
    await detectEngines();
    // Same engine as before won't re-trigger the engine.active effect, so refresh explicitly
    await fetchVessels();
  }

  function handleAddVessel() {
    uiState.isWizardOpen = true;
  }

  // ---------------------------------------------------------------------------
  // Derived counts for the stats bar
  // ---------------------------------------------------------------------------
  const runningCount = $derived(vessels.filter((v) => v.status === "running").length);
  const stoppedCount = $derived(vessels.filter((v) => v.status === "stopped").length);
  const totalCpu = $derived(shownVessels.reduce((sum, v) => sum + (v.cpu_percent || 0), 0).toFixed(1));
</script>

<svelte:head>
  <title>Vessels — Kapsule</title>
</svelte:head>

<div class="flex flex-col gap-6 animate-fade-in">
  <!-- Page header -->
  <div class="flex items-center justify-between">
    <div>
      <h1 class="text-lg font-semibold">Vessels</h1>
      <p class="text-xs text-[var(--color-kap-muted)] mt-0.5">
        {#if engine.active}
          Engine: <span class="capitalize font-medium text-[var(--color-kap-accent)]">{engine.active}</span>
          {#if engine.active === "podman"}
            · rootless
          {/if}
        {:else}
          No engine detected — is Podman or Docker running?
        {/if}
      </p>
    </div>

    <!-- Stats pills -->
    <div class="flex items-center gap-2">
      <span class="badge badge-running" style="background: var(--color-kap-surface2); color: var(--color-kap-text);">{totalCpu}% CPU Total</span>
      <span class="badge badge-running">{runningCount} running</span>
      <span class="badge badge-stopped">{stoppedCount} stopped</span>
    </div>
  </div>

  <!-- Engine warning banner -->
  {#if !engine.active && engine.status !== null}
    <div class="kap-card p-4 flex flex-col gap-3"
         style="border-color: var(--color-kap-warning); background: color-mix(in srgb, var(--color-kap-warning) 8%, var(--color-kap-surface));">
      <div class="flex items-center gap-3">
        <svg class="w-4 h-4 shrink-0 text-[var(--color-kap-warning)]" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
          <path d="M10.29 3.86L1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/>
          <line x1="12" y1="9" x2="12" y2="13"/><line x1="12" y1="17" x2="12.01" y2="17"/>
        </svg>
        <p class="text-xs font-medium text-[var(--color-kap-warning)]">
          No container engine detected
        </p>
        <button class="btn btn-ghost text-xs py-1 px-2.5 ml-auto shrink-0" onclick={retryDetection} disabled={engine.loading}>
          {#if engine.loading}
            <span class="w-3 h-3 rounded-full border-2 border-current/30 border-t-current animate-spin"></span>
            Detecting…
          {:else}
            Retry detection
          {/if}
        </button>
      </div>
      {#if engine.status.diagnostics && engine.status.diagnostics.length > 0}
        <div class="flex flex-col gap-2 pl-7">
          {#each engine.status.diagnostics as hint}
            <div class="text-xs text-[var(--color-kap-text-dim)] bg-[var(--color-kap-surface2)] rounded-lg px-3 py-2 font-mono leading-relaxed"
                 style="word-break: break-word;">
              {hint}
            </div>
          {/each}
        </div>
      {:else}
        <p class="text-xs text-[var(--color-kap-text-dim)] pl-7">
          Start a container engine to manage vessels.
        </p>
      {/if}
    </div>
  {/if}

  <!-- Engine unreachable banner (vessels below, if any, are the last known state) -->
  {#if loadError && engine.active}
    <div class="kap-card p-4 flex items-start gap-3"
         style="border-color: var(--color-kap-destruct); background: color-mix(in srgb, var(--color-kap-destruct) 8%, var(--color-kap-surface));">
      <svg class="w-4 h-4 shrink-0 mt-0.5 text-[var(--color-kap-destruct)]" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
        <circle cx="12" cy="12" r="10"/><line x1="12" y1="8" x2="12" y2="12"/><line x1="12" y1="16" x2="12.01" y2="16"/>
      </svg>
      <div class="flex flex-col gap-1 min-w-0">
        <p class="text-xs font-medium text-[var(--color-kap-destruct)]">
          {#if loadError.kind === "engine_unreachable"}
            Couldn't reach <span class="capitalize">{engine.active}</span> — is the daemon running? Kapsule reconnects automatically when it's back.
          {:else}
            Couldn't load vessels from <span class="capitalize">{engine.active}</span>.
          {/if}
        </p>
        <p class="text-xs font-mono text-[var(--color-kap-text-dim)]" style="word-break: break-word;">{loadError.message}</p>
      </div>
      <button class="btn btn-ghost text-xs py-1 px-2.5 ml-auto shrink-0" onclick={retryDetection} disabled={engine.loading}>
        {#if engine.loading}
          <span class="w-3 h-3 rounded-full border-2 border-current/30 border-t-current animate-spin"></span>
          Detecting…
        {:else}
          Retry detection
        {/if}
      </button>
    </div>
  {/if}

  <!-- Vessel grid or empty state -->
  {#if isLoading}
    <div class="flex flex-col items-center justify-center h-64 gap-4 animate-fade-in">
      <div class="w-8 h-8 rounded-full border-2 border-white/10 border-t-[var(--color-kap-accent)] animate-spin"></div>
      <span class="text-sm text-[var(--color-kap-muted)]">Loading vessels...</span>
    </div>
  {:else if vessels.length === 0 && !loadError}
    <EmptyState onAddVessel={handleAddVessel} />
  {:else}
    <div class="grid gap-4"
         style="grid-template-columns: repeat(auto-fill, minmax(240px, 1fr));">
      {#each shownVessels as vessel (vessel.id)}
        <VesselCard
          {vessel}
          onStart={handleStart}
          onResume={handleResume}
          onStop={handleStop}
          onDelete={handleDeleteRequest}
          onLogs={(id) => openTerminal(id, "logs")}
          onShell={(id) => openTerminal(id, "shell")}
          busyLabel={busy[vessel.id]}
        />
      {/each}
    </div>
  {/if}
</div>

<svelte:window onkeydown={(e) => { if (pendingDeleteId && !isDeleting && e.key === "Escape") cancelDelete(); }} />

<!-- Delete confirmation dialog -->
{#if pendingDeleteId}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 backdrop-blur-sm animate-fade-in" onclick={cancelDelete}>
    <div class="bg-[var(--color-kap-surface)] rounded-xl p-6 shadow-2xl border border-white/10 max-w-sm w-full mx-4 flex flex-col gap-4"
         onclick={(e) => e.stopPropagation()}>
      <div class="flex items-center gap-3">
        <div class="w-10 h-10 rounded-full bg-[color-mix(in_srgb,var(--color-kap-destruct)_15%,transparent)] flex items-center justify-center shrink-0">
          <svg class="w-5 h-5 text-[var(--color-kap-destruct)]" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
            <polyline points="3 6 5 6 21 6"/><path d="M19 6l-1 14H6L5 6"/><path d="M10 11v6"/><path d="M14 11v6"/>
            <path d="M9 6V4h6v2"/>
          </svg>
        </div>
        <div>
          <h3 class="font-semibold text-sm">Delete Vessel</h3>
          <p class="text-xs text-[var(--color-kap-muted)] mt-0.5">
            This will force-remove <span class="font-mono text-[var(--color-kap-text)]">{pendingDeleteName}</span> and all its data.
          </p>
        </div>
      </div>
      <div class="flex gap-2 justify-end">
        <button class="btn btn-ghost px-4 text-sm" onclick={cancelDelete} disabled={isDeleting}>Cancel</button>
        <button class="btn btn-danger px-4 text-sm flex items-center gap-2" onclick={confirmDelete} disabled={isDeleting}>
          {#if isDeleting}
            <div class="w-4 h-4 rounded-full border-2 border-white/20 border-t-white animate-spin"></div>
            Deleting...
          {:else}
            Delete
          {/if}
        </button>
      </div>
    </div>
  </div>
{/if}

<TerminalOverlay 
  vesselId={activeTerminalId} 
  vesselName={activeTerminalName}
  mode={terminalMode}
  onClose={() => activeTerminalId = null}
/>
