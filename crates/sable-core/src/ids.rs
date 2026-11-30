use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ulid::Ulid;

macro_rules! ulid_id {
    ($($(#[$meta:meta])* $name:ident),* $(,)?) => {$(
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Ulid);

        impl $name {
            pub fn new() -> Self { Self(Ulid::new()) }
        }

        impl Default for $name {
            fn default() -> Self { Self::new() }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { fmt::Display::fmt(&self.0, f) }
        }

        impl FromStr for $name {
            type Err = ulid::DecodeError;
            fn from_str(s: &str) -> Result<Self, Self::Err> { Ulid::from_string(s).map(Self) }
        }
    )*};
}

ulid_id!(
    /// Primary key of a library entry.
    GameId,
    /// Primary key of a launch target (an executable entry point of a game).
    TargetId,
    /// Primary key of a supervised play session.
    SessionId,
    /// Primary key of a host-state lease owned by a session.
    LeaseId,
    /// Primary key of a store source record.
    SourceId,
    /// Primary key of a library category.
    CategoryId,
    /// Primary key of a save snapshot archive.
    SnapshotId,
    /// Primary key of an install transaction.
    TxId,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_and_serialize_as_plain_strings() {
        let id = GameId::new();
        assert_eq!(id.to_string().parse::<GameId>().unwrap(), id);
        let sid = SessionId::new();
        assert_eq!(serde_json::to_string(&sid).unwrap(), format!("\"{sid}\""));
    }
}
