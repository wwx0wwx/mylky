CREATE TABLE IF NOT EXISTS user_settings (
    user_id TEXT PRIMARY KEY NOT NULL,
    background TEXT,
    language TEXT,
    theme TEXT,
    updated_at TEXT NOT NULL
);

