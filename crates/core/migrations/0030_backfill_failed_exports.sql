UPDATE photo_exports
SET status = 'failed',
    file_path = NULL,
    error = 'export worker job failed before upgrade',
    updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
WHERE status = 'queued'
  AND EXISTS (
      SELECT 1 FROM jobs
      WHERE jobs.kind = 'photo_export'
        AND jobs.user_id = photo_exports.user_id
        AND jobs.status = 'failed'
        AND jobs.payload LIKE '%"' || photo_exports.id || '"%'
  );
