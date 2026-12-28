ALTER TABLE photo_exports ADD COLUMN error TEXT NULL;

CREATE INDEX idx_photos_path ON photos(path(255));
CREATE INDEX idx_photos_thumbnail_path ON photos(thumbnail_path(255));

CREATE TABLE IF NOT EXISTS upload_intents (
    photo_id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    original_path VARCHAR(1024) NOT NULL,
    thumbnail_path VARCHAR(1024) NULL,
    size BIGINT NOT NULL,
    expires_at VARCHAR(64) NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    CONSTRAINT fk_upload_intents_user FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE INDEX idx_upload_intents_expires
    ON upload_intents(expires_at, created_at);
CREATE INDEX idx_upload_intents_user
    ON upload_intents(user_id);

CREATE TABLE IF NOT EXISTS photo_trash (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    album_id VARCHAR(255) NULL,
    filename VARCHAR(512) NOT NULL,
    path VARCHAR(1024) NOT NULL,
    thumbnail_path VARCHAR(1024) NULL,
    mime VARCHAR(128) NOT NULL,
    size BIGINT NOT NULL,
    width BIGINT,
    height BIGINT,
    created_at VARCHAR(64) NOT NULL,
    deleted_at VARCHAR(64) NOT NULL,
    deleted_by VARCHAR(255) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE INDEX idx_photo_trash_user_deleted
    ON photo_trash(user_id, deleted_at);
