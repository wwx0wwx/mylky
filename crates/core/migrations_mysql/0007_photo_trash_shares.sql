CREATE TABLE IF NOT EXISTS photo_trash_shares (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    photo_id VARCHAR(255) NOT NULL,
    token VARCHAR(255) NOT NULL,
    expires_at VARCHAR(64) NULL,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE INDEX idx_photo_trash_shares_photo
    ON photo_trash_shares(photo_id);
