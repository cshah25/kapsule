<script lang="ts">
  /**
   * library/+page.svelte — Images on this machine, and Docker Hub to pull more.
   */
  import LocalImages from "$lib/components/LocalImages.svelte";
  import RegistryExplorer from "$lib/components/RegistryExplorer.svelte";
  import { uiState } from "$lib/stores/ui.svelte";

  const tabs = [
    { id: "local", label: "On this machine" },
    { id: "hub", label: "Docker Hub" },
  ] as const;
</script>

<svelte:head>
  <title>Library — Kapsule</title>
</svelte:head>

<div class="flex flex-col gap-5 animate-fade-in h-full">
  <div class="flex items-end justify-between gap-4 flex-wrap">
    <div>
      <h1 class="text-lg font-semibold">Library</h1>
      <p class="text-sm text-[var(--color-kap-muted)] mt-1">
        {uiState.libraryTab === "local"
          ? "Images stored by your container engine."
          : "Browse and pull images from Docker Hub."}
      </p>
    </div>

    <div class="flex gap-1 p-1 rounded-[var(--radius-kap-sm)] bg-[var(--color-kap-surface2)]" role="tablist">
      {#each tabs as tab (tab.id)}
        <button
          role="tab"
          aria-selected={uiState.libraryTab === tab.id}
          class="px-3 py-1 text-sm rounded-[calc(var(--radius-kap-sm)-2px)] transition-colors
                 {uiState.libraryTab === tab.id
                   ? 'bg-[var(--color-kap-surface)] text-[var(--color-kap-text)] shadow-sm'
                   : 'text-[var(--color-kap-muted)] hover:text-[var(--color-kap-text)]'}"
          onclick={() => (uiState.libraryTab = tab.id)}
        >
          {tab.label}
        </button>
      {/each}
    </div>
  </div>

  {#if uiState.libraryTab === "local"}
    <LocalImages onBrowse={() => (uiState.libraryTab = "hub")} />
  {:else}
    <RegistryExplorer />
  {/if}
</div>
