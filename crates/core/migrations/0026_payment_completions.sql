CREATE TABLE IF NOT EXISTS payment_completions (
    order_id TEXT PRIMARY KEY NOT NULL,
    payment_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    transaction_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (provider, transaction_id)
);
