CREATE TABLE IF NOT EXISTS photo_trash_shares (
    id TEXT PRIMARY KEY NOT NULL,
    photo_id TEXT NOT NULL,
    token TEXT NOT NULL,
    expires_at TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_photo_trash_shares_photo
    ON photo_trash_shares(photo_id);
