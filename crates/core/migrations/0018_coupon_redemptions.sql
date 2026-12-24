ALTER TABLE coupons ADD COLUMN per_user_limit INTEGER NOT NULL DEFAULT 0;

CREATE TABLE IF NOT EXISTS coupon_redemptions (
    id TEXT PRIMARY KEY NOT NULL,
    coupon_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    order_id TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_coupon_redemptions_user
    ON coupon_redemptions(coupon_id, user_id);

