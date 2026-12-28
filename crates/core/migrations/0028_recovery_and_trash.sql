ALTER TABLE photo_exports ADD COLUMN error TEXT;

CREATE INDEX IF NOT EXISTS idx_photos_path ON photos(path);
CREATE INDEX IF NOT EXISTS idx_photos_thumbnail_path ON photos(thumbnail_path);

CREATE TABLE IF NOT EXISTS upload_intents (
    photo_id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL,
    original_path TEXT NOT NULL,
    thumbnail_path TEXT,
    size INTEGER NOT NULL,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_upload_intents_expires
    ON upload_intents(expires_at, created_at);
CREATE INDEX IF NOT EXISTS idx_upload_intents_user
    ON upload_intents(user_id);

CREATE TABLE IF NOT EXISTS photo_trash (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL,
    album_id TEXT,
    filename TEXT NOT NULL,
    path TEXT NOT NULL,
    thumbnail_path TEXT,
    mime TEXT NOT NULL,
    size INTEGER NOT NULL,
    width INTEGER,
    height INTEGER,
    created_at TEXT NOT NULL,
    deleted_at TEXT NOT NULL,
    deleted_by TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_photo_trash_user_deleted
    ON photo_trash(user_id, deleted_at);
