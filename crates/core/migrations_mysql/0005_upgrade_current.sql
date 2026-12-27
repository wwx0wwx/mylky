CREATE TABLE IF NOT EXISTS upgrade_current (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    object_path VARCHAR(2048) NOT NULL,
    job_id VARCHAR(255) NOT NULL,
    generation BIGINT NOT NULL,
    job_created_at VARCHAR(64) NOT NULL,
    updated_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

INSERT IGNORE INTO upgrade_current
    (id, object_path, job_id, generation, job_created_at, updated_at)
VALUES
    ('current', 'upgrades/current.json', '', -1, '', '1970-01-01T00:00:00Z');
