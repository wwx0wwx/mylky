CREATE TABLE IF NOT EXISTS upgrade_current (
    id TEXT PRIMARY KEY NOT NULL,
    object_path TEXT NOT NULL,
    job_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    job_created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

INSERT OR IGNORE INTO upgrade_current
    (id, object_path, job_id, generation, job_created_at, updated_at)
VALUES
    ('current', 'upgrades/current.json', '', -1, '', '1970-01-01T00:00:00Z');
