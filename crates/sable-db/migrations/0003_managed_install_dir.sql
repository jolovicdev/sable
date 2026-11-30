-- Whether Sable created the game's install directory, which makes it safe to delete on
-- uninstall. Completed installs recorded by the installer are Sable's.
ALTER TABLE games ADD COLUMN install_dir_managed INTEGER NOT NULL DEFAULT 0
    CHECK (install_dir_managed IN (0, 1));

UPDATE games SET install_dir_managed = 1
WHERE install_dir IS NOT NULL
  AND EXISTS (
      SELECT 1 FROM install_transactions t
      WHERE t.state = 'completed' AND t.target_dir = games.install_dir
  );
