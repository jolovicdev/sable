use rusqlite::Connection;
use sable_core::records::Lease;
use sable_core::{LeaseId, SessionId};

use crate::Result;
use crate::sql::*;

table_model!(Lease, "active_leases", [
    id: str, session_id: str, lease_kind => kind: str, payload_json => payload: json, created_at: raw
]);

crud_fns!(insert Lease; delete LeaseId; list_all "ORDER BY created_at, id" => Lease;);

pub fn list_for_session(conn: &Connection, session_id: SessionId) -> Result<Vec<Lease>> {
    T.many(
        conn,
        "WHERE session_id = ?1 ORDER BY created_at, id",
        [session_id.to_string()],
    )
}
