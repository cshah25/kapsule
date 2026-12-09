//! exec.rs — Interactive shell sessions inside running vessels
//!
//! A session is a TTY exec (`docker exec -it`) whose output is streamed to the
//! webview as raw bytes, so xterm.js receives exactly what the PTY produced
//! (escape sequences and multi-byte UTF-8 split across chunks included).
//! Keystrokes come back through `write_exec`, and `resize_exec` keeps the
//! PTY's size in step with the terminal widget.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions, StartExecResults};
use futures_util::StreamExt;
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Manager, State};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;

use crate::error::{ErrorKind, KapsuleError, Result};
use crate::AppState;

/// Prefer bash when the image has it; fall back to POSIX sh (Alpine, BusyBox).
const SHELL_CMD: [&str; 3] = [
    "/bin/sh",
    "-c",
    "if command -v bash >/dev/null 2>&1; then exec bash -l; else exec sh -l; fi",
];

/// One live shell. Keyed by the engine's exec ID in [`ExecSessions`].
pub struct ExecSession {
    /// The exec's stdin. Behind its own lock so writing a keystroke never
    /// holds the session map.
    input: Mutex<Pin<Box<dyn AsyncWrite + Send>>>,
    /// Task forwarding the exec's output to the webview.
    reader: tauri::async_runtime::JoinHandle<()>,
}

pub type ExecSessions = Mutex<HashMap<String, Arc<ExecSession>>>;

/// Sent once on `on_exit` when the shell ends on its own.
#[derive(Serialize, Clone, ts_rs::TS)]
#[ts(export)]
pub struct ExecExit {
    /// The shell's exit code, if the engine reported one.
    pub code: Option<i64>,
}

/// Start a shell in a running vessel. Returns the session ID used by the
/// other exec commands. Output arrives on `on_output` as raw bytes; `on_exit`
/// fires once when the shell process ends (not when the session is closed
/// from the UI).
#[tauri::command]
pub async fn open_exec(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    cols: u16,
    rows: u16,
    on_output: Channel<InvokeResponseBody>,
    on_exit: Channel<ExecExit>,
) -> Result<String> {
    let docker = state.get_client().await?;

    let exec = docker
        .create_exec(
            &id,
            CreateExecOptions {
                attach_stdin: Some(true),
                attach_stdout: Some(true),
                attach_stderr: Some(true),
                tty: Some(true),
                env: Some(vec!["TERM=xterm-256color", "COLORTERM=truecolor"]),
                cmd: Some(SHELL_CMD.to_vec()),
                ..Default::default()
            },
        )
        .await
        .map_err(|e| match KapsuleError::from(e) {
            e if e.kind == ErrorKind::NotRunning => {
                KapsuleError::new(ErrorKind::NotRunning, "The vessel is not running")
            }
            e => e.context("Could not start a shell"),
        })?;
    let exec_id = exec.id;

    let started = docker
        .start_exec(
            &exec_id,
            Some(StartExecOptions {
                detach: false,
                tty: true,
                output_capacity: None,
            }),
        )
        .await
        .map_err(|e| KapsuleError::from(e).context("Could not attach to the shell"))?;

    let StartExecResults::Attached { mut output, input } = started else {
        return Err(KapsuleError::new(
            ErrorKind::Engine,
            "The engine started the shell detached",
        ));
    };

    // Size the PTY before the first prompt is drawn. The engine rejects a
    // resize until the process exists, so a failure here is not fatal.
    let _ = docker
        .resize_exec(
            &exec_id,
            ResizeExecOptions {
                height: rows,
                width: cols,
            },
        )
        .await;

    // Hold the map lock across spawn + insert: a shell that exits at once
    // would otherwise remove its entry before it was added, leaking it.
    let mut sessions = state.exec_sessions.lock().await;
    let reader = {
        let docker = docker.clone();
        let exec_id = exec_id.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(chunk) = output.next().await {
                match chunk {
                    Ok(out) => {
                        let bytes = out.into_bytes().to_vec();
                        if on_output.send(InvokeResponseBody::Raw(bytes)).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            // The shell ended (exit, or the container stopped). Closing from
            // the UI aborts this task instead, so it never gets here.
            let code = docker
                .inspect_exec(&exec_id)
                .await
                .ok()
                .and_then(|info| info.exit_code);
            let _ = on_exit.send(ExecExit { code });
            app.state::<AppState>()
                .exec_sessions
                .lock()
                .await
                .remove(&exec_id);
        })
    };
    sessions.insert(
        exec_id.clone(),
        Arc::new(ExecSession {
            input: Mutex::new(input),
            reader,
        }),
    );
    drop(sessions);

    Ok(exec_id)
}

/// Send keystrokes (or pasted text) to a shell.
#[tauri::command]
pub async fn write_exec(state: State<'_, AppState>, session: String, data: String) -> Result<()> {
    let session = state
        .exec_sessions
        .lock()
        .await
        .get(&session)
        .cloned()
        .ok_or_else(|| KapsuleError::new(ErrorKind::NotFound, "This shell session has ended"))?;
    let mut input = session.input.lock().await;
    input.write_all(data.as_bytes()).await?;
    input.flush().await?;
    Ok(())
}

/// Resize a shell's PTY to match the terminal widget.
#[tauri::command]
pub async fn resize_exec(
    state: State<'_, AppState>,
    session: String,
    cols: u16,
    rows: u16,
) -> Result<()> {
    if cols == 0 || rows == 0 {
        return Ok(()); // Hidden or not yet laid out
    }
    let docker = state.get_client().await?;
    docker
        .resize_exec(
            &session,
            ResizeExecOptions {
                height: rows,
                width: cols,
            },
        )
        .await?;
    Ok(())
}

/// End a shell session from the UI.
///
/// Sends Ctrl-C and `exit` so an idle shell quits cleanly, then drops the
/// connection, which hangs up the PTY. On Docker this ends the session even
/// with a full-screen program (vim) in the foreground.
#[tauri::command]
pub async fn close_exec(state: State<'_, AppState>, session: String) -> Result<()> {
    let Some(session) = state.exec_sessions.lock().await.remove(&session) else {
        return Ok(()); // Already ended on its own
    };
    {
        let mut input = session.input.lock().await;
        let _ = input.write_all(b"\x03\nexit\n").await;
        let _ = input.flush().await;
        let _ = input.shutdown().await;
    }
    session.reader.abort();
    Ok(())
}
