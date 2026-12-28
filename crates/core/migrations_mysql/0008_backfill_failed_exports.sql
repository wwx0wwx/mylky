UPDATE photo_exports
SET status = 'failed',
    file_path = NULL,
    error = 'export worker job failed before upgrade',
    updated_at = DATE_FORMAT(UTC_TIMESTAMP(), '%Y-%m-%dT%H:%i:%sZ')
WHERE status = 'queued'
  AND EXISTS (
      SELECT 1 FROM jobs
      WHERE jobs.kind = 'photo_export'
        AND jobs.user_id = photo_exports.user_id
        AND jobs.status = 'failed'
        AND jobs.payload LIKE CONCAT('%"', photo_exports.id, '"%')
  );
