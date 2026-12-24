CREATE TABLE IF NOT EXISTS album_tags (
    album_id TEXT NOT NULL,
    tag_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (album_id, tag_id)
);

CREATE INDEX IF NOT EXISTS idx_album_tags_album ON album_tags(album_id);

