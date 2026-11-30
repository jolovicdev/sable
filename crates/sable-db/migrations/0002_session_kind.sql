-- Sessions run either the game or a Wine tool (winecfg, regedit, ...) in its prefix.
ALTER TABLE sessions ADD COLUMN kind TEXT NOT NULL DEFAULT 'game'
    CHECK (kind = 'game' OR kind LIKE 'tool:_%');
