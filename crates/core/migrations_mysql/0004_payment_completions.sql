CREATE TABLE IF NOT EXISTS payment_completions (
    order_id VARCHAR(255) PRIMARY KEY NOT NULL,
    payment_id VARCHAR(255) NOT NULL,
    provider VARCHAR(128) NOT NULL,
    transaction_id VARCHAR(255) NOT NULL,
    created_at VARCHAR(64) NOT NULL,
    UNIQUE KEY uq_payment_completions_provider_transaction (provider, transaction_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
