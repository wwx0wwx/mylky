ALTER TABLE jobs ADD COLUMN run_at TEXT;
ALTER TABLE jobs ADD COLUMN lease_owner TEXT;
ALTER TABLE jobs ADD COLUMN lease_expires_at TEXT;
ALTER TABLE jobs ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;

UPDATE jobs
SET run_at = created_at
WHERE run_at IS NULL AND kind <> 'auto_delete_photo';
UPDATE jobs
SET lease_expires_at = updated_at
WHERE status = 'running' AND lease_expires_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_jobs_claim ON jobs(status, run_at, created_at);
CREATE INDEX IF NOT EXISTS idx_jobs_lease ON jobs(status, lease_expires_at);
CREATE INDEX IF NOT EXISTS idx_jobs_lease_owner ON jobs(lease_owner);

CREATE TABLE IF NOT EXISTS worker_object_cleanup (
    id TEXT PRIMARY KEY NOT NULL,
    job_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    photo_id TEXT,
    object_path TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT NOT NULL,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_worker_cleanup_due
    ON worker_object_cleanup(next_attempt_at, created_at);
CREATE INDEX IF NOT EXISTS idx_worker_cleanup_job
    ON worker_object_cleanup(job_id, generation);
