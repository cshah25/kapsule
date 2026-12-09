//! error.rs — The one error type every command returns
//!
//! Serialised as `{ kind, message }`: `kind` lets the UI react to a
//! category of failure (offer Retry when the engine is down, explain an
//! image that's still in use) without matching on message text, and
//! `message` is ready to show to the user.

use serde::Serialize;
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ErrorKind {
    /// No container engine is selected (none was detected).
    NoEngine,
    /// The engine's socket can't be reached, or stopped responding.
    EngineUnreachable,
    /// The container, image or exec session doesn't exist (any more).
    NotFound,
    /// Something by that name already exists.
    Conflict,
    /// A vessel or another image still depends on it.
    InUse,
    /// The vessel has to be running for this.
    NotRunning,
    /// The request itself is invalid (bad name, path, port, …).
    InvalidInput,
    /// A registry or other remote service couldn't be reached.
    Network,
    /// A local file operation failed.
    Io,
    /// Any other error reported by the engine.
    Engine,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS, thiserror::Error)]
#[error("{message}")]
#[ts(export)]
pub struct KapsuleError {
    pub kind: ErrorKind,
    pub message: String,
}

pub type Result<T, E = KapsuleError> = std::result::Result<T, E>;

impl KapsuleError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidInput, message)
    }

    /// Prefix the message with what was being attempted, keeping the kind.
    pub fn context(mut self, what: &str) -> Self {
        self.message = format!("{}: {}", what, self.message);
        self
    }
}

impl From<bollard::errors::Error> for KapsuleError {
    fn from(e: bollard::errors::Error) -> Self {
        use bollard::errors::Error as E;
        match e {
            E::DockerResponseServerError {
                status_code,
                message,
            } => {
                let kind = match status_code {
                    404 => ErrorKind::NotFound,
                    409 if message.contains("is not running") => ErrorKind::NotRunning,
                    // "The container name "/x" is already in use": a name clash,
                    // checked first because it also mentions "container"
                    409 if message.contains("already in use") => ErrorKind::Conflict,
                    409 if message.contains("container") || message.contains("child") => {
                        ErrorKind::InUse
                    }
                    409 => ErrorKind::Conflict,
                    400 => ErrorKind::InvalidInput,
                    _ => ErrorKind::Engine,
                };
                Self::new(kind, message)
            }
            // The socket is gone, refused, or the daemon stopped answering
            E::IOError { .. }
            | E::HyperResponseError { .. }
            | E::HyperLegacyError { .. }
            | E::RequestTimeoutError
            | E::SocketNotFoundError(_) => Self::new(
                ErrorKind::EngineUnreachable,
                format!("The container engine isn't responding ({})", e),
            ),
            e => Self::new(ErrorKind::Engine, e.to_string()),
        }
    }
}

impl From<std::io::Error> for KapsuleError {
    fn from(e: std::io::Error) -> Self {
        Self::new(ErrorKind::Io, e.to_string())
    }
}

impl From<reqwest::Error> for KapsuleError {
    fn from(e: reqwest::Error) -> Self {
        Self::new(ErrorKind::Network, e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bollard::errors::Error as E;

    fn server(status_code: u16, message: &str) -> KapsuleError {
        E::DockerResponseServerError {
            status_code,
            message: message.into(),
        }
        .into()
    }

    #[test]
    fn maps_engine_status_codes() {
        assert_eq!(
            server(404, "No such container: x").kind,
            ErrorKind::NotFound
        );
        assert_eq!(
            server(
                409,
                "Conflict. The container name \"/x\" is already in use by container \"1a2b\""
            )
            .kind,
            ErrorKind::Conflict
        );
        assert_eq!(server(500, "boom").kind, ErrorKind::Engine);
    }

    #[test]
    fn real_engine_conflicts() {
        // Messages as Docker 29 sends them
        let not_running = server(409, "container 1a2b is not running");
        assert_eq!(not_running.kind, ErrorKind::NotRunning);
        let image_in_use = server(
            409,
            "conflict: unable to delete alpine:latest (must be forced) - container a170b02ea301 is using its referenced image 694479177966",
        );
        assert_eq!(image_in_use.kind, ErrorKind::InUse);
        let has_children = server(
            409,
            "conflict: unable to delete 1a2b (cannot be forced) - image has dependent child images",
        );
        assert_eq!(has_children.kind, ErrorKind::InUse);
    }

    #[test]
    fn unreachable_socket() {
        let e: KapsuleError = E::SocketNotFoundError("/var/run/docker.sock".into()).into();
        assert_eq!(e.kind, ErrorKind::EngineUnreachable);
    }

    #[test]
    fn serialises_for_the_ui() {
        let e = KapsuleError::new(ErrorKind::NotRunning, "The vessel is not running");
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"kind":"not_running","message":"The vessel is not running"}"#
        );
    }

    #[test]
    fn context_keeps_kind() {
        let e = KapsuleError::invalid("bad").context("Create vessel");
        assert_eq!(e.kind, ErrorKind::InvalidInput);
        assert_eq!(e.message, "Create vessel: bad");
    }
}
