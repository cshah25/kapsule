<script lang="ts">
  /**
   * LocalImages.svelte — Images stored by the active engine.
   *
   * Lists each image with its size and the vessels using it, and lets the
   * user remove images or clean up unused ones. Stays current through the
   * engine monitor's image and container events.
   */
  import { invoke } from "@tauri-apps/api/core";
  import { onMount, untrack } from "svelte";
  import type { LocalImage } from "$lib/types";
  import { activeEngine } from "$lib/stores/engine";
  import { monitor } from "$lib/stores/monitor.svelte";
  import { toast } from "$lib/stores/toast.svelte";
  import { openWizard } from "$lib/stores/ui.svelte";
  import { formatAge, formatBytes } from "$lib/format";

  interface Props {
    /** Switch to the Docker Hub tab (from the empty state). */
    onBrowse: () => void;
  }
  let { onBrowse }: Props = $props();

  let images = $state<LocalImage[]>([]);
  let isLoading = $state(true);
  let loadError = $state<string | null>(null);
  /** Disk usage with shared layers counted once; null until known. */
  let diskUsage = $state<number | null>(null);

  let filter = $state("");
  type SortKey = "created" | "size" | "name";
  let sortKey = $state<SortKey>("created");
  let sortDesc = $state(true);

  // Removal and cleanup dialogs
  let pendingRemove = $state<LocalImage | null>(null);
  let removing = $state(false);
  let cleanupOpen = $state(false);
  let pruneAll = $state(false);
  let pruning = $state(false);

  // ---------------------------------------------------------------------------
  // Loading
  // ---------------------------------------------------------------------------

  let fetchSeq = 0;

  async function fetchImages() {
    if (!$activeEngine) {
      isLoading = false;
      return;
    }
    const seq = ++fetchSeq;
    try {
      const list = await invoke<LocalImage[]>("list_images");
      if (seq !== fetchSeq) return;
      images = list;
      loadError = null;
    } catch (err) {
      if (seq !== fetchSeq) return;
      loadError = String(err);
    }
    isLoading = false;

    // Can be slow on busy engines, so it doesn't hold up the list
    invoke<number | null>("images_disk_usage")
      .then((usage) => {
        if (seq === fetchSeq) diskUsage = usage;
      })
      .catch(() => {});
  }

  let refetchTimer: ReturnType<typeof setTimeout> | undefined;
  function scheduleFetch() {
    clearTimeout(refetchTimer);
    refetchTimer = setTimeout(fetchImages, 150);
  }

  // Images change on pull/tag/delete; "used by" changes with containers
  $effect(() => {
    void $activeEngine;
    void monitor.imageRevision;
    void monitor.revision;
    untrack(scheduleFetch);
  });

  onMount(() => () => clearTimeout(refetchTimer));

  // ---------------------------------------------------------------------------
  // Derived views
  // ---------------------------------------------------------------------------

  function displayName(img: LocalImage): string {
    return img.tags[0] ?? "<untagged>";
  }

  function shortId(img: LocalImage): string {
    return img.id.replace(/^sha256:/, "").slice(0, 12);
  }

  const unused = $derived(images.filter((i) => i.used_by.length === 0));
  const dangling = $derived(unused.filter((i) => i.tags.length === 0));
  const sumSize = (list: LocalImage[]) => list.reduce((acc, i) => acc + i.size, 0);
  const totalSize = $derived(diskUsage ?? sumSize(images));

  const shown = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    const list = q
      ? images.filter(
          (i) =>
            i.tags.some((t) => t.toLowerCase().includes(q)) ||
            shortId(i).includes(q) ||
            i.used_by.some((n) => n.toLowerCase().includes(q)),
        )
      : [...images];
    const dir = sortDesc ? -1 : 1;
    list.sort((a, b) => {
      switch (sortKey) {
        case "size":
          return (a.size - b.size) * dir;
        case "name":
          return displayName(a).localeCompare(displayName(b)) * dir;
        default:
          return (a.created - b.created) * dir;
      }
    });
    return list;
  });

  function toggleSort(key: SortKey) {
    if (sortKey === key) {
      sortDesc = !sortDesc;
    } else {
      sortKey = key;
      // Biggest and newest first; names A→Z
      sortDesc = key !== "name";
    }
  }

  // ---------------------------------------------------------------------------
  // Actions
  // ---------------------------------------------------------------------------

  async function confirmRemove() {
    if (!pendingRemove) return;
    const img = pendingRemove;
    removing = true;
    try {
      await invoke("remove_image", { id: img.id });
      toast.success(`Removed ${displayName(img)}`);
      pendingRemove = null;
      await fetchImages();
    } catch (err) {
      toast.error(`Couldn't remove ${displayName(img)}: ${err}`);
    } finally {
      removing = false;
    }
  }

  async function confirmCleanup() {
    pruning = true;
    try {
      const report = await invoke<{ images_removed: number; space_reclaimed: number }>(
        "prune_images",
        { all: pruneAll },
      );
      if (report.images_removed === 0) {
        toast.success("Nothing to clean up");
      } else {
        const n = report.images_removed;
        toast.success(`Removed ${n} image${n === 1 ? "" : "s"}, freed ${formatBytes(report.space_reclaimed)}`);
      }
      cleanupOpen = false;
      await fetchImages();
    } catch (err) {
      toast.error(`Cleanup failed: ${err}`);
    } finally {
      pruning = false;
    }
  }

  function openCleanup() {
    // Default to the safe option when there's dangling junk to clear
    pruneAll = dangling.length === 0;
    cleanupOpen = true;
  }

  function handleKey(e: KeyboardEvent) {
    if (e.key !== "Escape") return;
    if (pendingRemove && !removing) pendingRemove = null;
    else if (cleanupOpen && !pruning) cleanupOpen = false;
  }
</script>

<svelte:window onkeydown={handleKey} />

<div class="flex flex-col gap-4 flex-1 min-h-0 animate-fade-in">
  <!-- Summary + controls -->
  <div class="flex flex-wrap items-center gap-3">
    <p class="text-sm text-[var(--color-kap-text-dim)]">
      <span class="font-medium text-[var(--color-kap-text)]">{images.length}</span>
      image{images.length === 1 ? "" : "s"}
      · <span class="font-medium text-[var(--color-kap-text)]">{formatBytes(totalSize)}</span> on disk
      {#if unused.length > 0}
        · {unused.length} unused
      {/if}
    </p>
    <div class="flex items-center gap-2 ml-auto">
      <input
        class="kap-input w-56 text-sm py-1.5"
        placeholder="Filter images…"
        bind:value={filter}
        aria-label="Filter images"
      />
      <button
        class="btn btn-ghost text-sm py-1.5"
        onclick={openCleanup}
        disabled={unused.length === 0}
        title={unused.length === 0 ? "Every image is used by a vessel" : "Remove images no vessel uses"}
      >
        <svg class="w-3.5 h-3.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
          <path d="M3 6h18"/><path d="M8 6V4h8v2"/><path d="M19 6l-1 14H6L5 6"/>
        </svg>
        Clean up…
      </button>
    </div>
  </div>

  {#if loadError}
    <div class="kap-card p-4 text-xs flex flex-col gap-1"
         style="border-color: var(--color-kap-destruct); background: color-mix(in srgb, var(--color-kap-destruct) 8%, var(--color-kap-surface));">
      <p class="font-medium text-[var(--color-kap-destruct)]">Couldn't load images</p>
      <p class="font-mono text-[var(--color-kap-text-dim)]" style="word-break: break-word;">{loadError}</p>
    </div>
  {/if}

  {#if isLoading}
    <div class="flex items-center gap-2 text-sm text-[var(--color-kap-muted)] py-8 justify-center">
      <div class="w-4 h-4 rounded-full border-2 border-white/20 border-t-white animate-spin"></div>
      Loading images…
    </div>
  {:else if images.length === 0 && !loadError}
    <div class="kap-card p-10 flex flex-col items-center gap-3 text-center">
      <p class="text-sm font-medium">No images yet</p>
      <p class="text-xs text-[var(--color-kap-muted)] max-w-sm">
        Images you pull, or that vessels are created from, show up here.
      </p>
      <button class="btn btn-primary text-sm mt-1" onclick={onBrowse}>Browse Docker Hub</button>
    </div>
  {:else}
    <div class="kap-card flex-1 min-h-0 overflow-y-auto kap-scrollbar p-0">
      <table class="w-full text-sm">
        <thead class="sticky top-0 bg-[var(--color-kap-surface)] z-10">
          <tr class="text-left text-[11px] uppercase tracking-wider text-[var(--color-kap-muted)] border-b border-[var(--color-kap-border)]">
            {#snippet sortHeader(key: SortKey, label: string, extra = "")}
              <th class="font-semibold px-4 py-2.5 {extra}"
                  aria-sort={sortKey === key ? (sortDesc ? "descending" : "ascending") : "none"}>
                <button class="inline-flex items-center gap-1 hover:text-[var(--color-kap-text)] uppercase tracking-wider"
                        onclick={() => toggleSort(key)}>
                  {label}
                  {#if sortKey === key}
                    <span aria-hidden="true">{sortDesc ? "↓" : "↑"}</span>
                  {/if}
                </button>
              </th>
            {/snippet}
            {@render sortHeader("name", "Image")}
            {@render sortHeader("size", "Size", "text-right")}
            {@render sortHeader("created", "Created")}
            <th class="font-semibold px-4 py-2.5">Used by</th>
            <th class="px-4 py-2.5"><span class="sr-only">Actions</span></th>
          </tr>
        </thead>
        <tbody>
          {#each shown as img (img.id)}
            <tr class="border-b border-[var(--color-kap-border)] last:border-b-0 hover:bg-white/[0.02]">
              <td class="px-4 py-2.5 align-top">
                <div class="flex flex-col gap-1 min-w-0">
                  <span class="font-medium break-all {img.tags.length === 0 ? 'text-[var(--color-kap-muted)] italic' : ''}">
                    {displayName(img)}
                  </span>
                  <div class="flex flex-wrap items-center gap-1.5">
                    <span class="font-mono text-[11px] text-[var(--color-kap-muted)]">{shortId(img)}</span>
                    {#each img.tags.slice(1) as tag (tag)}
                      <span class="text-[11px] font-mono rounded px-1.5 bg-[var(--color-kap-surface2)] text-[var(--color-kap-text-dim)] break-all">{tag}</span>
                    {/each}
                  </div>
                </div>
              </td>
              <td class="px-4 py-2.5 align-top text-right tabular-nums whitespace-nowrap">{formatBytes(img.size)}</td>
              <td class="px-4 py-2.5 align-top whitespace-nowrap text-[var(--color-kap-text-dim)]"
                  title={new Date(img.created * 1000).toLocaleString()}>
                {formatAge(img.created)}
              </td>
              <td class="px-4 py-2.5 align-top">
                {#if img.used_by.length > 0}
                  <span class="text-xs text-[var(--color-kap-text-dim)] break-all">{img.used_by.join(", ")}</span>
                {:else}
                  <span class="badge badge-stopped text-[10px]">Unused</span>
                {/if}
              </td>
              <td class="px-4 py-2.5 align-top">
                <div class="flex items-center justify-end gap-1">
                  {#if img.tags.length > 0}
                    <button class="btn btn-primary text-xs py-1.5 px-3 whitespace-nowrap"
                            onclick={() => openWizard(img.tags[0])}
                            title="Create a vessel from {img.tags[0]}">
                      Create Vessel
                    </button>
                  {/if}
                  <button
                    class="btn btn-ghost text-xs py-1 px-2 text-[var(--color-kap-destruct)] hover:bg-[color-mix(in_srgb,var(--color-kap-destruct)_15%,transparent)] disabled:opacity-30 disabled:cursor-not-allowed"
                    onclick={() => (pendingRemove = img)}
                    disabled={img.used_by.length > 0}
                    title={img.used_by.length > 0 ? `In use by ${img.used_by.join(", ")}. Delete those vessels first.` : "Remove image"}
                    aria-label="Remove {displayName(img)}"
                  >
                    <svg class="w-3.5 h-3.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
                      <polyline points="3 6 5 6 21 6"/><path d="M19 6l-1 14H6L5 6"/><path d="M10 11v6"/><path d="M14 11v6"/>
                      <path d="M9 6V4h6v2"/>
                    </svg>
                  </button>
                </div>
              </td>
            </tr>
          {/each}
          {#if shown.length === 0}
            <tr><td colspan="5" class="px-4 py-8 text-center text-sm text-[var(--color-kap-muted)]">No images match “{filter}”.</td></tr>
          {/if}
        </tbody>
      </table>
    </div>
  {/if}
</div>

<!-- Remove confirmation -->
{#if pendingRemove}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 backdrop-blur-sm animate-fade-in"
       onclick={() => { if (!removing) pendingRemove = null; }}>
    <div class="bg-[var(--color-kap-surface)] rounded-xl p-6 shadow-2xl border border-white/10 max-w-sm w-full mx-4 flex flex-col gap-4"
         onclick={(e) => e.stopPropagation()}>
      <div>
        <h3 class="font-semibold text-sm">Remove image</h3>
        <p class="text-xs text-[var(--color-kap-muted)] mt-1 leading-relaxed">
          Remove <span class="font-mono text-[var(--color-kap-text)] break-all">{displayName(pendingRemove)}</span>
          {#if pendingRemove.tags.length > 1}
            and its other {pendingRemove.tags.length - 1} tag{pendingRemove.tags.length === 2 ? "" : "s"}
          {/if}
          ({formatBytes(pendingRemove.size)})? You can pull it again later.
        </p>
      </div>
      <div class="flex gap-2 justify-end">
        <button class="btn btn-ghost px-4 text-sm" onclick={() => (pendingRemove = null)} disabled={removing}>Cancel</button>
        <button class="btn btn-danger px-4 text-sm flex items-center gap-2" onclick={confirmRemove} disabled={removing}>
          {#if removing}
            <div class="w-4 h-4 rounded-full border-2 border-white/20 border-t-white animate-spin"></div>
            Removing…
          {:else}
            Remove
          {/if}
        </button>
      </div>
    </div>
  </div>
{/if}

<!-- Cleanup dialog -->
{#if cleanupOpen}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 backdrop-blur-sm animate-fade-in"
       onclick={() => { if (!pruning) cleanupOpen = false; }}>
    <div class="bg-[var(--color-kap-surface)] rounded-xl p-6 shadow-2xl border border-white/10 max-w-md w-full mx-4 flex flex-col gap-4"
         onclick={(e) => e.stopPropagation()}>
      <h3 class="font-semibold text-sm">Clean up images</h3>
      <fieldset class="flex flex-col gap-2" disabled={pruning}>
        <legend class="sr-only">What to remove</legend>
        <label class="kap-card p-3 flex gap-3 cursor-pointer {!pruneAll ? 'border-[var(--color-kap-accent)]' : ''} {dangling.length === 0 ? 'opacity-50 cursor-not-allowed' : ''}">
          <input type="radio" name="prune" class="mt-0.5" checked={!pruneAll} onchange={() => (pruneAll = false)} disabled={dangling.length === 0} />
          <span class="flex flex-col gap-0.5">
            <span class="text-sm font-medium">Untagged leftovers</span>
            <span class="text-xs text-[var(--color-kap-muted)]">
              {dangling.length} image{dangling.length === 1 ? "" : "s"}, up to {formatBytes(sumSize(dangling))}.
              Old layers left behind when a tag was pulled again.
            </span>
          </span>
        </label>
        <label class="kap-card p-3 flex gap-3 cursor-pointer {pruneAll ? 'border-[var(--color-kap-accent)]' : ''}">
          <input type="radio" name="prune" class="mt-0.5" checked={pruneAll} onchange={() => (pruneAll = true)} />
          <span class="flex flex-col gap-0.5">
            <span class="text-sm font-medium">Every image no vessel uses</span>
            <span class="text-xs text-[var(--color-kap-muted)]">
              {unused.length} image{unused.length === 1 ? "" : "s"}, up to {formatBytes(sumSize(unused))}.
              Includes images you pulled but haven't used yet.
            </span>
          </span>
        </label>
      </fieldset>
      <div class="flex gap-2 justify-end">
        <button class="btn btn-ghost px-4 text-sm" onclick={() => (cleanupOpen = false)} disabled={pruning}>Cancel</button>
        <button class="btn btn-danger px-4 text-sm flex items-center gap-2" onclick={confirmCleanup} disabled={pruning}>
          {#if pruning}
            <div class="w-4 h-4 rounded-full border-2 border-white/20 border-t-white animate-spin"></div>
            Cleaning up…
          {:else}
            Remove
          {/if}
        </button>
      </div>
    </div>
  </div>
{/if}
