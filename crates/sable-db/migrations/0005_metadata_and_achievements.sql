CREATE TABLE game_metadata (
    game_id             TEXT PRIMARY KEY REFERENCES games(id) ON DELETE CASCADE,
    summary             TEXT,
    developers_json     TEXT NOT NULL DEFAULT '[]',
    publishers_json     TEXT NOT NULL DEFAULT '[]',
    genres_json         TEXT NOT NULL DEFAULT '[]',
    metacritic_score    INTEGER,
    protondb_tier       TEXT,
    protondb_confidence TEXT,
    steam_deck_status   TEXT,
    steam_appid         TEXT,
    source              TEXT NOT NULL,
    updated_at          INTEGER NOT NULL
) STRICT;

CREATE TABLE game_achievements (
    game_id         TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    provider        TEXT NOT NULL,
    external_id     TEXT NOT NULL,
    name            TEXT NOT NULL,
    description     TEXT,
    icon_url        TEXT,
    unlocked        INTEGER NOT NULL DEFAULT 0 CHECK (unlocked IN (0, 1)),
    unlocked_at     INTEGER,
    rarity_percent  REAL,
    hidden          INTEGER NOT NULL DEFAULT 0 CHECK (hidden IN (0, 1)),
    PRIMARY KEY (game_id, provider, external_id)
) STRICT;

CREATE INDEX idx_game_achievements_game ON game_achievements(game_id);
