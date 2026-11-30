use sable_core::SnapshotId;
use sable_core::records::SaveSnapshot;

use crate::sql::*;

table_model!(SaveSnapshot, "save_snapshots", [
    id: str, game_id: str, session_id: str_opt, archive_path: path,
    byte_size: raw, sha256: raw, trigger_kind => trigger: str, created_at: raw
]);

crud_fns!(
    insert SaveSnapshot;
    get SnapshotId => SaveSnapshot;
    list_for_game "ORDER BY created_at DESC, id DESC" => SaveSnapshot;
);
