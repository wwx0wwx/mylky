CREATE TABLE IF NOT EXISTS album_grants (
    token_hash CHAR(64) PRIMARY KEY NOT NULL,
    album_id VARCHAR(255) NOT NULL,
    expires_at VARCHAR(64) NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    CONSTRAINT fk_album_grants_album FOREIGN KEY (album_id) REFERENCES albums(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE INDEX idx_album_grants_album ON album_grants(album_id);
CREATE INDEX idx_album_grants_expiry ON album_grants(expires_at);
