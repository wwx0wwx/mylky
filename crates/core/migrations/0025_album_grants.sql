CREATE TABLE IF NOT EXISTS album_grants (
    token_hash TEXT PRIMARY KEY NOT NULL,
    album_id TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY (album_id) REFERENCES albums(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_album_grants_album ON album_grants(album_id);
CREATE INDEX IF NOT EXISTS idx_album_grants_expiry ON album_grants(expires_at);
