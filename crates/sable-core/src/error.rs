use serde::{Deserialize, Serialize};

macro_rules! define_errors {
    ($(#[error($msg:literal)] $variant:ident $({ $($field:ident: $ty:ty),* $(,)? })?),* $(,)?) => {
        /// Stable machine-readable error codes carried across IPC so clients can render actionable diagnostics.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum ErrorCode {
            $($variant,)*
        }

        #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
        #[serde(tag = "code", rename_all = "snake_case")]
        pub enum SableError {
            $(#[error($msg)] $variant $({ $($field: $ty),* })?,)*
        }

        impl SableError {
            pub fn code(&self) -> ErrorCode {
                match self {
                    $(Self::$variant { .. } => ErrorCode::$variant,)*
                }
            }
        }
    };
}

define_errors! {
    #[error("{kind} {id:?} not found")]
    NotFound { kind: String, id: String },
    #[error("{kind} {id:?} already exists")]
    AlreadyExists { kind: String, id: String },
    #[error("invalid input: {message}")]
    InvalidInput { message: String },
    #[error("conflict: {message}")]
    Conflict { message: String },
    #[error("step {step} ({label}): {message}")]
    InstallStepFailed { step: usize, label: String, message: String },
    #[error("prefix is in use by runtime {active_runtime}; cannot start it with {requested_runtime}")]
    PrefixBusyWithDifferentRuntime { active_runtime: String, requested_runtime: String },
    #[error("runtime {runtime} is not installed")]
    RuntimeMissing { runtime: String },
    #[error("executable {path} does not exist")]
    ExecutableMissing { path: String },
    #[error("{game} is already running")]
    AlreadyRunning { game: String },
    #[error("{what} is not running")]
    NotRunning { what: String },
    #[error("unsupported: {message}")]
    Unsupported { message: String },
    #[error("I/O error: {message}")]
    Io { message: String },
    #[error("database error: {message}")]
    Database { message: String },
    #[error("network error: {message}")]
    Network { message: String },
    #[error("keyring error: {message}")]
    Keyring { message: String },
    #[error("operation cancelled")]
    Cancelled,
    #[error("internal error: {message}")]
    Internal { message: String },
}

macro_rules! msg_ctor {
    ($($fn_name:ident => $variant:ident),* $(,)?) => {$(
        pub fn $fn_name(err: impl ToString) -> Self {
            Self::$variant { message: err.to_string() }
        }
    )*};
}

impl SableError {
    pub fn not_found(kind: impl Into<String>, id: impl ToString) -> Self {
        Self::NotFound {
            kind: kind.into(),
            id: id.to_string(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::InvalidInput {
            message: message.into(),
        }
    }

    msg_ctor!(internal => Internal, io => Io, network => Network);
}

impl From<std::io::Error> for SableError {
    fn from(err: std::io::Error) -> Self {
        Self::io(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_serialize_with_stable_codes() {
        let err = SableError::PrefixBusyWithDifferentRuntime {
            active_runtime: "ge-proton:A".into(),
            requested_runtime: "ge-proton:B".into(),
        };
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(json["code"], "prefix_busy_with_different_runtime");
        let back: SableError = serde_json::from_value(json).unwrap();
        assert_eq!(
            (&back, back.code()),
            (&err, ErrorCode::PrefixBusyWithDifferentRuntime)
        );
    }
}
