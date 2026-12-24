CREATE TABLE IF NOT EXISTS users (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    email VARCHAR(255) NOT NULL UNIQUE,
    name VARCHAR(255) NOT NULL,
    password_hash VARCHAR(255) NOT NULL,
    role VARCHAR(64) NOT NULL DEFAULT 'user',
    created_at VARCHAR(64) NOT NULL,
    phone VARCHAR(64)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS tokens (
    token_hash VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    expires_at VARCHAR(64) NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    CONSTRAINT fk_tokens_user FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS settings (
    `key` VARCHAR(191) PRIMARY KEY NOT NULL,
    value VARCHAR(4096) NOT NULL,
    updated_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS albums (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    name VARCHAR(255) NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    password_hash VARCHAR(255),
    CONSTRAINT fk_albums_user FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS photos (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    album_id VARCHAR(255),
    filename VARCHAR(512) NOT NULL,
    path VARCHAR(1024) NOT NULL,
    thumbnail_path VARCHAR(1024),
    mime VARCHAR(128) NOT NULL,
    size BIGINT NOT NULL,
    width BIGINT,
    height BIGINT,
    created_at VARCHAR(64) NOT NULL,
    CONSTRAINT fk_photos_user FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
    CONSTRAINT fk_photos_album FOREIGN KEY (album_id) REFERENCES albums(id) ON DELETE SET NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS shares (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    photo_id VARCHAR(255) NOT NULL,
    token VARCHAR(255) NOT NULL UNIQUE,
    expires_at VARCHAR(64),
    created_at VARCHAR(64) NOT NULL,
    CONSTRAINT fk_shares_photo FOREIGN KEY (photo_id) REFERENCES photos(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS jobs (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    kind VARCHAR(64) NOT NULL,
    status VARCHAR(64) NOT NULL,
    payload VARCHAR(4096) NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    updated_at VARCHAR(64) NOT NULL,
    user_id VARCHAR(255)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS ai_tasks (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    photo_id VARCHAR(255) NOT NULL,
    kind VARCHAR(64) NOT NULL,
    status VARCHAR(64) NOT NULL,
    result VARCHAR(4096),
    created_at VARCHAR(64) NOT NULL,
    updated_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS photo_exports (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    format VARCHAR(32) NOT NULL,
    status VARCHAR(64) NOT NULL,
    file_path VARCHAR(1024),
    created_at VARCHAR(64) NOT NULL,
    updated_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS themes (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    version VARCHAR(64) NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 0,
    config VARCHAR(4096) NOT NULL,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS plans (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    price_cents BIGINT NOT NULL,
    capacity_bytes BIGINT NOT NULL,
    duration_days BIGINT NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 1,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS orders (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    plan_id VARCHAR(255) NOT NULL,
    amount_cents BIGINT NOT NULL,
    status VARCHAR(64) NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    updated_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS notices (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    title VARCHAR(512) NOT NULL,
    content VARCHAR(4096) NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 1,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS pages (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    slug VARCHAR(255) NOT NULL UNIQUE,
    title VARCHAR(512) NOT NULL,
    content VARCHAR(4096) NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 1,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS feedbacks (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    content VARCHAR(4096) NOT NULL,
    status VARCHAR(64) NOT NULL DEFAULT 'open',
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS tickets (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    subject VARCHAR(512) NOT NULL,
    status VARCHAR(64) NOT NULL DEFAULT 'open',
    created_at VARCHAR(64) NOT NULL,
    updated_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS ticket_replies (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    ticket_id VARCHAR(255) NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    content VARCHAR(4096) NOT NULL,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS reports (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    photo_id VARCHAR(255) NOT NULL,
    reason VARCHAR(1024) NOT NULL,
    status VARCHAR(64) NOT NULL DEFAULT 'open',
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS likes (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    photo_id VARCHAR(255) NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    UNIQUE KEY uq_likes_user_photo (user_id, photo_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS order_payments (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    order_id VARCHAR(255) NOT NULL,
    provider VARCHAR(128) NOT NULL,
    transaction_id VARCHAR(255) NOT NULL,
    amount_cents BIGINT NOT NULL,
    status VARCHAR(64) NOT NULL,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS notifications (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    title VARCHAR(512) NOT NULL,
    body VARCHAR(4096) NOT NULL,
    read_at VARCHAR(64),
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS storage_drivers (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    driver VARCHAR(64) NOT NULL,
    config VARCHAR(4096) NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 1,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS ai_drivers (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    driver VARCHAR(64) NOT NULL,
    config VARCHAR(4096) NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 1,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS payment_drivers (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    driver VARCHAR(64) NOT NULL,
    config VARCHAR(4096) NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 1,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS verification_codes (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    email VARCHAR(255) NOT NULL,
    purpose VARCHAR(64) NOT NULL,
    code VARCHAR(64) NOT NULL,
    expires_at VARCHAR(64) NOT NULL,
    used_at VARCHAR(64),
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS mail_drivers (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    driver VARCHAR(64) NOT NULL,
    config VARCHAR(4096) NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 1,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS sms_drivers (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    driver VARCHAR(64) NOT NULL,
    config VARCHAR(4096) NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 1,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS `groups` (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    permissions VARCHAR(4096) NOT NULL,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS user_groups (
    user_id VARCHAR(255) NOT NULL,
    group_id VARCHAR(255) NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    PRIMARY KEY (user_id, group_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS user_capacities (
    user_id VARCHAR(255) PRIMARY KEY NOT NULL,
    capacity_bytes BIGINT NOT NULL DEFAULT 0,
    used_bytes BIGINT NOT NULL DEFAULT 0,
    updated_at VARCHAR(64) NOT NULL,
    expires_at VARCHAR(64)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS tags (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL UNIQUE,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS taggables (
    tag_id VARCHAR(255) NOT NULL,
    photo_id VARCHAR(255) NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    PRIMARY KEY (tag_id, photo_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS scan_tasks (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    photo_id VARCHAR(255) NOT NULL,
    status VARCHAR(64) NOT NULL,
    result VARCHAR(4096),
    created_at VARCHAR(64) NOT NULL,
    updated_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS scan_drivers (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    driver VARCHAR(64) NOT NULL,
    config VARCHAR(4096) NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 1,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS coupons (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    code VARCHAR(255) NOT NULL UNIQUE,
    discount_cents BIGINT NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 1,
    expires_at VARCHAR(64),
    created_at VARCHAR(64) NOT NULL,
    max_uses BIGINT NOT NULL DEFAULT 0,
    used_count BIGINT NOT NULL DEFAULT 0,
    per_user_limit BIGINT NOT NULL DEFAULT 0
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS coupon_redemptions (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    coupon_id VARCHAR(255) NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    order_id VARCHAR(255) NOT NULL,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS album_tags (
    album_id VARCHAR(255) NOT NULL,
    tag_id VARCHAR(255) NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    PRIMARY KEY (album_id, tag_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS oauth_providers (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    name VARCHAR(255) NOT NULL,
    driver VARCHAR(64) NOT NULL,
    config VARCHAR(4096) NOT NULL,
    enabled BIGINT NOT NULL DEFAULT 1,
    created_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS oauth_binds (
    id VARCHAR(255) PRIMARY KEY NOT NULL,
    user_id VARCHAR(255) NOT NULL,
    provider_id VARCHAR(255) NOT NULL,
    openid VARCHAR(255) NOT NULL,
    name VARCHAR(255),
    email VARCHAR(255),
    created_at VARCHAR(64) NOT NULL,
    UNIQUE KEY uq_oauth_bind (provider_id, openid)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS user_settings (
    user_id VARCHAR(255) PRIMARY KEY NOT NULL,
    background VARCHAR(4096),
    language VARCHAR(64),
    theme VARCHAR(255),
    updated_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE INDEX idx_photos_user_created ON photos(user_id, created_at);
CREATE INDEX idx_albums_user_created ON albums(user_id, created_at);
CREATE INDEX idx_shares_token ON shares(token);
CREATE INDEX idx_ai_tasks_user ON ai_tasks(user_id, created_at);
CREATE INDEX idx_exports_user ON photo_exports(user_id, created_at);
CREATE INDEX idx_orders_user ON orders(user_id, created_at);
CREATE INDEX idx_notices_enabled ON notices(enabled, created_at);
CREATE INDEX idx_tickets_user ON tickets(user_id, created_at);
CREATE INDEX idx_reports_photo ON reports(photo_id, created_at);
CREATE INDEX idx_order_payments_order ON order_payments(order_id, created_at);
CREATE INDEX idx_notifications_user ON notifications(user_id, created_at);
CREATE INDEX idx_storage_drivers_enabled ON storage_drivers(enabled);
CREATE INDEX idx_ai_drivers_enabled ON ai_drivers(enabled);
CREATE INDEX idx_payment_drivers_enabled ON payment_drivers(enabled);
CREATE INDEX idx_verification_codes_email ON verification_codes(email, purpose, created_at);
CREATE INDEX idx_mail_drivers_enabled ON mail_drivers(enabled);
CREATE INDEX idx_sms_drivers_enabled ON sms_drivers(enabled);
CREATE INDEX idx_user_groups_user ON user_groups(user_id);
CREATE INDEX idx_taggables_photo ON taggables(photo_id);
CREATE INDEX idx_scan_tasks_user ON scan_tasks(user_id, created_at);
CREATE INDEX idx_scan_drivers_enabled ON scan_drivers(enabled);
CREATE INDEX idx_coupons_code ON coupons(code);
CREATE INDEX idx_coupon_redemptions_user ON coupon_redemptions(coupon_id, user_id);
CREATE INDEX idx_album_tags_album ON album_tags(album_id);
CREATE INDEX idx_oauth_binds_user ON oauth_binds(user_id);
