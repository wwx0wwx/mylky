CREATE TABLE IF NOT EXISTS tags (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS taggables (
    tag_id TEXT NOT NULL,
    photo_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (tag_id, photo_id)
);

CREATE INDEX IF NOT EXISTS idx_taggables_photo ON taggables(photo_id);

