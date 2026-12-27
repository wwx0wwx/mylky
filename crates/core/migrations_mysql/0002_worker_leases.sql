ALTER TABLE jobs
    ADD COLUMN run_at VARCHAR(64) NULL,
    ADD COLUMN lease_owner VARCHAR(255) NULL,
    ADD COLUMN lease_expires_at VARCHAR(64) NULL,
    ADD COLUMN generation BIGINT NOT NULL DEFAULT 0;

UPDATE jobs
SET run_at = created_at
WHERE run_at IS NULL AND kind <> 'auto_delete_photo';
UPDATE jobs
SET lease_expires_at = updated_at
WHERE status = 'running' AND lease_expires_at IS NULL;

CREATE INDEX idx_jobs_claim ON jobs(status, run_at, created_at);
CREATE INDEX idx_jobs_lease ON jobs(status, lease_expires_at);
CREATE INDEX idx_jobs_lease_owner ON jobs(lease_owner);

CREATE TABLE IF NOT EXISTS worker_object_cleanup (
    id VARCHAR(64) PRIMARY KEY NOT NULL,
    job_id VARCHAR(255) NOT NULL,
    generation BIGINT NOT NULL,
    photo_id VARCHAR(255) NULL,
    object_path VARCHAR(2048) NOT NULL,
    attempts BIGINT NOT NULL DEFAULT 0,
    next_attempt_at VARCHAR(64) NOT NULL,
    last_error TEXT NULL,
    created_at VARCHAR(64) NOT NULL,
    updated_at VARCHAR(64) NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE INDEX idx_worker_cleanup_due
    ON worker_object_cleanup(next_attempt_at, created_at);
CREATE INDEX idx_worker_cleanup_job
    ON worker_object_cleanup(job_id, generation);
