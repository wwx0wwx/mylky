CREATE TABLE IF NOT EXISTS mail_drivers (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    driver TEXT NOT NULL,
    config TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_mail_drivers_enabled ON mail_drivers(enabled);

