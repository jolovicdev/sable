CREATE TABLE games (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    sort_title TEXT NOT NULL,
    runner_kind TEXT NOT NULL,
    platform TEXT NOT NULL,
    install_state TEXT NOT NULL,
    install_dir TEXT,
    default_target_id TEXT,
    release_year INTEGER,
    playtime_seconds INTEGER NOT NULL DEFAULT 0,
    last_played_at INTEGER,
    installed_at INTEGER,
    favorite INTEGER NOT NULL DEFAULT 0,
    hidden INTEGER NOT NULL DEFAULT 0,
    umu_id TEXT,
    discord_app_id TEXT,
    notes TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE game_sources (
    id TEXT PRIMARY KEY,
    game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    external_id TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    UNIQUE(provider, external_id)
) STRICT;

CREATE TABLE launch_targets (
    id TEXT PRIMARY KEY,
    game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    executable TEXT NOT NULL,
    working_dir TEXT,
    args_json TEXT NOT NULL DEFAULT '[]',
    env_patch_json TEXT NOT NULL DEFAULT '{}',
    sort_order INTEGER NOT NULL DEFAULT 0
) STRICT;

-- scope_kind is 'global', 'runner' or 'game'; scope_key is 'global', a runner key or a game id.
CREATE TABLE config_layers (
    scope_kind TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    patch_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (scope_kind, scope_key)
) STRICT;

CREATE TABLE runtimes (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    version TEXT NOT NULL,
    install_path TEXT NOT NULL,
    sha256 TEXT,
    arch TEXT NOT NULL,
    installed_at INTEGER NOT NULL,
    UNIQUE(kind, version, arch)
) STRICT;

CREATE TABLE prefixes (
    id TEXT PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    arch TEXT NOT NULL,
    engine_kind TEXT NOT NULL,
    last_runtime_id TEXT REFERENCES runtimes(id) ON DELETE SET NULL,
    dll_manifest_json TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    target_id TEXT REFERENCES launch_targets(id) ON DELETE SET NULL,
    state TEXT NOT NULL,
    cgroup_unit TEXT,
    shim_pid INTEGER,
    boot_id TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    ended_at INTEGER,
    duration_seconds INTEGER NOT NULL DEFAULT 0,
    exit_code INTEGER,
    failure_reason TEXT,
    log_path TEXT NOT NULL
) STRICT;

CREATE TABLE active_leases (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    lease_kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;

CREATE TABLE install_transactions (
    id TEXT PRIMARY KEY,
    game_slug TEXT NOT NULL,
    state TEXT NOT NULL,
    plan_json TEXT NOT NULL,
    current_step INTEGER NOT NULL DEFAULT 0,
    staging_dir TEXT NOT NULL,
    target_dir TEXT NOT NULL,
    error_text TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE media_assets (
    game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    local_path TEXT NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    accent_oklch TEXT,
    secondary_oklch TEXT,
    source TEXT NOT NULL,
    PRIMARY KEY (game_id, kind)
) STRICT;

CREATE TABLE categories (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    sort_order INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE game_categories (
    game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    category_id TEXT NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
    PRIMARY KEY (game_id, category_id)
) STRICT;

CREATE TABLE save_snapshots (
    id TEXT PRIMARY KEY,
    game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    archive_path TEXT NOT NULL,
    byte_size INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    trigger_kind TEXT NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_games_sort_title ON games(sort_title);
CREATE INDEX idx_games_last_played ON games(last_played_at DESC);
CREATE INDEX idx_sessions_game_started ON sessions(game_id, started_at DESC);
CREATE INDEX idx_launch_targets_game ON launch_targets(game_id, sort_order);
CREATE INDEX idx_active_leases_session ON active_leases(session_id);
CREATE INDEX idx_save_snapshots_game ON save_snapshots(game_id, created_at DESC);
