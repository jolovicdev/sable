use sable_core::{LaunchTarget, TargetId};

use crate::sql::*;

table_model!(LaunchTarget, "launch_targets", [
    id: str, game_id: str, name: raw, executable: path, working_dir: path_opt,
    args_json => args: json, env_patch_json => env_patch: json, sort_order: raw
]);

crud_fns!(
    insert LaunchTarget;
    get TargetId => LaunchTarget;
    delete TargetId;
    list_for_game "ORDER BY sort_order, name" => LaunchTarget;
);
