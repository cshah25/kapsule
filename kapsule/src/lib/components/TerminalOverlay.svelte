<script lang="ts">
  /**
   * TerminalOverlay.svelte — xterm.js overlay for a vessel.
   *
   *  - "logs":  read-only follow of the container's output.
   *  - "shell": interactive TTY exec session (bash, else sh) inside a running vessel.
   */
  import { onDestroy } from "svelte";
  import { Terminal } from "@xterm/xterm";
  import { FitAddon } from "@xterm/addon-fit";
  import { Channel, invoke } from "@tauri-apps/api/core";
  import "@xterm/xterm/css/xterm.css";
  import type { TerminalMode } from "$lib/types";

  interface Props {
    vesselId: string | null;
    vesselName: string | null;
    mode: TerminalMode;
    onClose: () => void;
  }

  let { vesselId, vesselName, mode, onClose }: Props = $props();

  let terminalContainer = $state<HTMLDivElement>();
  let term: Terminal | null = null;
  let fitAddon: FitAddon | null = null;
  let resizeObserver: ResizeObserver | null = null;

  /** Bumped on every open/close so callbacks from an old stream or session are ignored. */
  let generation = 0;
  /** Mode of the terminal currently built, so close knows what to tear down. */
  let openMode: TerminalMode | null = null;

  // Shell session state
  let sessionId: string | null = null;
  let shellEnded = $state(false);
  let pendingInput = "";
  let writing = false;

  function initTerminal(m: TerminalMode) {
    term = new Terminal({
      theme: {
        background: "#1e1e1e",
        foreground: "#d4d4d4",
      },
      fontFamily: "monospace",
      fontSize: 13,
      // A PTY already sends \r\n; logs from a non-TTY container may not
      convertEol: m === "logs",
      disableStdin: m === "logs",
      cursorBlink: m === "shell",
      scrollback: 5000,
    });
    fitAddon = new FitAddon();
    term.loadAddon(fitAddon);
    openMode = m;
  }

  function openTerminal() {
    // `term.element` is set once xterm has been attached to the DOM
    if (!term || !terminalContainer || term.element) return;
    term.open(terminalContainer);
    fitAddon?.fit();

    // Observe container resizes
    resizeObserver = new ResizeObserver(() => fitAddon?.fit());
    resizeObserver.observe(terminalContainer);
  }

  /** Stop the backend stream or shell and dispose xterm. The overlay's DOM is
   *  removed on close, so the next open must build a fresh terminal. */
  function closeTerminal() {
    generation++;
    resizeObserver?.disconnect();
    resizeObserver = null;

    if (openMode === "logs") {
      invoke("stop_vessel_logs").catch((err) => console.error("Failed to stop log stream:", err));
    } else if (openMode === "shell" && sessionId) {
      invoke("close_exec", { session: sessionId }).catch((err) =>
        console.error("Failed to close shell:", err),
      );
    }
    sessionId = null;
    pendingInput = "";
    openMode = null;

    term?.dispose();
    term = null;
    fitAddon = null;
  }

  // ---------------------------------------------------------------------------
  // Logs
  // ---------------------------------------------------------------------------

  async function startLogStream(id: string, gen: number) {
    if (!term) return;
    term.clear();

    const channel = new Channel<string>();
    channel.onmessage = (message) => {
      if (gen !== generation) return;
      term?.write(message.replace(/\n/g, "\r\n"));
    };

    try {
      await invoke("stream_vessel_logs", { id, onMessage: channel });
    } catch (err) {
      if (gen === generation) {
        console.error("Log stream error:", err);
        term?.write(`\r\n\x1b[31mError streaming logs: ${err}\x1b[0m\r\n`);
      }
    }
  }

  // ---------------------------------------------------------------------------
  // Shell
  // ---------------------------------------------------------------------------

  /** Queue keystrokes and send them one invoke at a time: concurrent invokes
   *  aren't guaranteed to run in order, which would scramble fast typing or pastes. */
  function sendInput(data: string) {
    if (!sessionId) return;
    pendingInput += data;
    if (!writing) void flushInput();
  }

  async function flushInput() {
    writing = true;
    while (pendingInput && sessionId) {
      const chunk = pendingInput;
      pendingInput = "";
      try {
        await invoke("write_exec", { session: sessionId, data: chunk });
      } catch (err) {
        console.error("Failed to write to shell:", err);
        pendingInput = "";
      }
    }
    writing = false;
  }

  /** Ctrl+Shift+C / Ctrl+Shift+V copy and paste, as in desktop terminals.
   *  Plain Ctrl+C must still reach the shell as an interrupt. */
  function handleClipboardKeys(e: KeyboardEvent): boolean {
    if (e.type !== "keydown" || !e.ctrlKey || !e.shiftKey) return true;
    const key = e.key.toLowerCase();
    if (key === "c") {
      const selection = term?.getSelection();
      if (selection) navigator.clipboard.writeText(selection).catch(() => {});
      e.preventDefault();
      return false;
    }
    if (key === "v") {
      navigator.clipboard
        .readText()
        .then((text) => text && term?.paste(text))
        .catch(() => {});
      e.preventDefault();
      return false;
    }
    return true;
  }

  /** Wire input, resize and clipboard once per terminal (a reconnect reuses it). */
  function attachShellHandlers() {
    if (!term) return;
    term.attachCustomKeyEventHandler(handleClipboardKeys);
    term.onData(sendInput);
    term.onResize(({ cols, rows }) => {
      if (sessionId) {
        invoke("resize_exec", { session: sessionId, cols, rows }).catch(() => {});
      }
    });
  }

  async function startShell(id: string, gen: number) {
    if (!term) return;
    shellEnded = false;
    let exited = false;

    const output = new Channel<ArrayBuffer>();
    output.onmessage = (buf) => {
      if (gen !== generation) return;
      term?.write(new Uint8Array(buf));
    };

    const exit = new Channel<{ code: number | null }>();
    exit.onmessage = ({ code }) => {
      if (gen !== generation) return;
      exited = true;
      sessionId = null;
      shellEnded = true;
      const suffix = code == null ? "" : ` with code ${code}`;
      term?.write(`\r\n\x1b[90m— shell exited${suffix} —\x1b[0m\r\n`);
    };

    try {
      const sid = await invoke<string>("open_exec", {
        id,
        cols: term.cols,
        rows: term.rows,
        onOutput: output,
        onExit: exit,
      });
      if (gen !== generation) {
        // Closed while the shell was starting
        invoke("close_exec", { session: sid }).catch(() => {});
        return;
      }
      if (!exited) sessionId = sid;
      term.focus();
    } catch (err) {
      if (gen === generation) {
        shellEnded = true;
        term.write(`\x1b[31m${err}\x1b[0m\r\n`);
      }
    }
  }

  function restartShell() {
    const id = vesselId;
    if (!id || !term) return;
    generation++;
    sessionId = null;
    pendingInput = "";
    term.reset();
    startShell(id, generation);
  }

  // ---------------------------------------------------------------------------
  // Lifecycle
  // ---------------------------------------------------------------------------

  // Rebuild whenever the vessel or mode changes
  $effect(() => {
    const id = vesselId;
    const m = mode;
    closeTerminal();
    if (!id) return;

    initTerminal(m);
    const gen = generation;
    // Need to defer opening until the DOM element is rendered
    requestAnimationFrame(() => {
      if (gen !== generation) return; // Closed before the frame fired
      openTerminal();
      if (m === "shell") {
        attachShellHandlers();
        startShell(id, gen);
      } else {
        startLogStream(id, gen);
      }
    });
  });

  onDestroy(closeTerminal);

  // Escape and backdrop clicks close the read-only log view only: in a shell,
  // Escape belongs to the program (vim, less) and a stray click shouldn't end it.
  function handleWindowKey(e: KeyboardEvent) {
    if (vesselId && mode === "logs" && e.key === "Escape") onClose();
  }
</script>

<svelte:window onkeydown={handleWindowKey} />

{#if vesselId}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="fixed inset-0 bg-black/60 backdrop-blur-sm z-50 flex items-center justify-center p-8 animate-fade-in"
       onclick={() => { if (mode === "logs") onClose(); }}>
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="bg-[var(--color-kap-window)] rounded-xl w-full max-w-4xl h-full max-h-[70vh] shadow-2xl flex flex-col overflow-hidden border border-white/10"
         onclick={(e) => e.stopPropagation()}>

      <div class="flex items-center justify-between px-4 py-2 border-b border-white/10 bg-[#1e1e1e]">
        <div class="flex items-center gap-2">
          <svg class="w-4 h-4 text-white/50" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2">
            <polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/>
          </svg>
          <span class="text-sm font-semibold tracking-wide text-white/80">
            {vesselName} {mode === "shell" ? "shell" : "logs"}
          </span>
          {#if mode === "shell"}
            <span class="text-[11px] text-white/35 hidden sm:inline">Ctrl+Shift+C / V to copy and paste</span>
          {/if}
        </div>
        <div class="flex items-center gap-1">
          {#if mode === "shell" && shellEnded}
            <button class="btn btn-ghost text-xs py-1 px-2.5 text-white/70 hover:text-white" onclick={restartShell}>
              Reconnect
            </button>
          {/if}
          <button aria-label="Close terminal" class="btn btn-ghost p-1 rounded-full text-white/50 hover:text-white" onclick={onClose}>
            <svg class="w-4 h-4" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M18 6L6 18M6 6l12 12"/></svg>
          </button>
        </div>
      </div>

      <div class="flex-1 bg-[#1e1e1e] p-2 overflow-hidden relative">
        <div class="absolute inset-2" bind:this={terminalContainer}></div>
      </div>
    </div>
  </div>
{/if}
