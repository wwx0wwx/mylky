#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OPERATIONS="$ROOT/scripts/operations.sh"
TMP_DIR="$(mktemp -d)"
SCHEDULER_PID=""
UNRELATED_PID=""

cleanup() {
    set +e
    if [[ -n "$SCHEDULER_PID" ]]; then
        kill "$SCHEDULER_PID" 2>/dev/null
        wait "$SCHEDULER_PID" 2>/dev/null
    fi
    if [[ -n "$UNRELATED_PID" ]]; then
        kill "$UNRELATED_PID" 2>/dev/null
        wait "$UNRELATED_PID" 2>/dev/null
    fi
    python3 - "$TMP_DIR" <<'PY'
import shutil
import sys

shutil.rmtree(sys.argv[1], ignore_errors=True)
PY
}
trap cleanup EXIT

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

bash -n "$OPERATIONS"
mkdir -p "$TMP_DIR/live/uploads" "$TMP_DIR/live/config" "$TMP_DIR/backups" "$TMP_DIR/bin"
export TMPDIR="$TMP_DIR"
export ONEIMG_DATABASE_URL="sqlite://$TMP_DIR/live/oneimg.db"
export ONEIMG_UPLOAD_DIR="$TMP_DIR/live/uploads"
export ONEIMG_CONFIG_DIR="$TMP_DIR/live/config"
export ONEIMG_BACKUP_DIR="$TMP_DIR/backups"
export ONEIMG_KEEP_SCRATCH=0

python3 - "$TMP_DIR/live/oneimg.db" <<'PY'
import sqlite3
import sys

connection = sqlite3.connect(sys.argv[1])
connection.execute("CREATE TABLE jobs (id TEXT, status TEXT)")
connection.execute("INSERT INTO jobs VALUES ('job-1', 'queued')")
connection.execute(
    "CREATE TABLE photos (id TEXT, path TEXT, size INTEGER, thumbnail_path TEXT)"
)
connection.execute("INSERT INTO photos VALUES ('photo-1', 'photo.txt', 11, NULL)")
connection.execute(
    "CREATE TABLE photo_trash (id TEXT, path TEXT, size INTEGER, thumbnail_path TEXT)"
)
connection.commit()
connection.close()
PY
printf 'image-bytes' > "$TMP_DIR/live/uploads/photo.txt"
printf 'ONEIMG_LICENSE_MODE=local\n' > "$TMP_DIR/live/config/oneimg.env"

BACKUP="$($OPERATIONS backup)"
[[ -d "$BACKUP" ]] || fail "backup directory was not created"
for artifact in SHA256SUMS backup-meta.env database.sqlite3 uploads.tar.gz config.tar.gz upload-files.json; do
    [[ -s "$BACKUP/$artifact" ]] || fail "missing backup artifact: $artifact"
done
(cd "$BACKUP" && sha256sum -c SHA256SUMS >/dev/null) || fail "manifest does not verify"

LIVE_HASH_BEFORE="$(sha256sum "$TMP_DIR/live/oneimg.db" | awk '{print $1}')"
RESTORE_OUTPUT="$(ONEIMG_KEEP_SCRATCH=1 "$OPERATIONS" restore "$BACKUP")"
SCRATCH_DIR="$(sed -n 's/^SCRATCH_DIR=//p' <<< "$RESTORE_OUTPUT")"
[[ -n "$SCRATCH_DIR" ]] || fail "scratch path was not reported"
python3 - "$SCRATCH_DIR/db/oneimg.db" <<'PY'
import sqlite3
import sys

connection = sqlite3.connect(sys.argv[1])
assert connection.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
assert connection.execute("SELECT COUNT(*) FROM jobs").fetchone()[0] == 1
connection.close()
PY
[[ "$(cat "$SCRATCH_DIR/uploads/photo.txt")" == image-bytes ]] || fail "uploads were not restored"
[[ -f "$SCRATCH_DIR/config/oneimg.env" ]] || fail "config was not restored"
python3 - "$BACKUP/upload-files.json" <<'PY'
import hashlib
import json
import sys

manifest = json.load(open(sys.argv[1]))
assert manifest["format"] == 1
assert manifest["files"] == [{
    "kind": "original",
    "photo_id": "photo-1",
    "path": "photo.txt",
    "size": 11,
    "sha256": hashlib.sha256(b"image-bytes").hexdigest(),
}]
PY
[[ "$LIVE_HASH_BEFORE" == "$(sha256sum "$TMP_DIR/live/oneimg.db" | awk '{print $1}')" ]] ||
    fail "scratch restore changed the live database"

CLEAN_RESTORE_OUTPUT="$(ONEIMG_KEEP_SCRATCH=0 "$OPERATIONS" restore "$BACKUP")"
CLEAN_SCRATCH_DIR="$(sed -n 's/^SCRATCH_DIR=//p' <<< "$CLEAN_RESTORE_OUTPUT")"
[[ -n "$CLEAN_SCRATCH_DIR" && ! -d "$CLEAN_SCRATCH_DIR" ]] ||
    fail "KEEP_SCRATCH=0 did not remove the local scratch directory"

cp -a "$BACKUP" "$TMP_DIR/tampered-backup"
printf 'tampered' >> "$TMP_DIR/tampered-backup/uploads.tar.gz"
if "$OPERATIONS" restore "$TMP_DIR/tampered-backup" >"$TMP_DIR/tampered.out" 2>&1; then
    fail "tampered backup was accepted"
fi
grep -q 'SHA256 verification failed' "$TMP_DIR/tampered.out" || fail "tamper error was not reported"

cp -a "$BACKUP" "$TMP_DIR/missing-original-backup"
mkdir -p "$TMP_DIR/empty-uploads"
tar -C "$TMP_DIR/empty-uploads" -czf "$TMP_DIR/missing-original-backup/uploads.tar.gz" .
(
    cd "$TMP_DIR/missing-original-backup"
    sha256sum backup-meta.env database.sqlite3 uploads.tar.gz config.tar.gz upload-files.json \
        > SHA256SUMS
)
if "$OPERATIONS" restore "$TMP_DIR/missing-original-backup" \
    >"$TMP_DIR/missing-original.out" 2>&1; then
    fail "backup missing a recorded original was accepted"
fi
grep -q 'restored photo file is missing' "$TMP_DIR/missing-original.out" ||
    fail "missing restored original was not identified"

ln -s /etc/passwd "$TMP_DIR/live/uploads/unsafe-link"
if "$OPERATIONS" backup >"$TMP_DIR/symlink-backup.out" 2>&1; then
    fail "backup accepted a symbolic link"
fi
grep -q 'symbolic link' "$TMP_DIR/symlink-backup.out" || fail "symlink rejection was not reported"
rm -f "$TMP_DIR/live/uploads/unsafe-link"

ln "$TMP_DIR/live/uploads/photo.txt" "$TMP_DIR/live/uploads/unsafe-hardlink"
if "$OPERATIONS" backup >"$TMP_DIR/hardlink-backup.out" 2>&1; then
    fail "backup accepted a hardlink"
fi
grep -q 'hardlink' "$TMP_DIR/hardlink-backup.out" || fail "hardlink rejection was not reported"
rm -f "$TMP_DIR/live/uploads/unsafe-hardlink"

mv "$TMP_DIR/live/uploads/photo.txt" "$TMP_DIR/live/uploads/photo.saved"
if "$OPERATIONS" backup >"$TMP_DIR/missing-source-backup.out" 2>&1; then
    fail "backup was created after an original had already gone missing"
fi
grep -q 'photo file is missing' "$TMP_DIR/missing-source-backup.out" ||
    fail "missing source original was not identified"
mv "$TMP_DIR/live/uploads/photo.saved" "$TMP_DIR/live/uploads/photo.txt"

ln -s oneimg.env "$TMP_DIR/live/config/config-link.env"
if ONEIMG_CONFIG_FILE="$TMP_DIR/live/config/config-link.env" "$OPERATIONS" backup >"$TMP_DIR/config-symlink-backup.out" 2>&1; then
    fail "backup accepted a symlinked config file"
fi
grep -Eq 'symbolic link|symlink' "$TMP_DIR/config-symlink-backup.out" ||
    fail "config symlink rejection was not reported"
rm -f "$TMP_DIR/live/config/config-link.env"

ln -s oneimg.db "$TMP_DIR/live/oneimg-link.db"
if ONEIMG_DATABASE_URL="sqlite://$TMP_DIR/live/oneimg-link.db" "$OPERATIONS" backup >"$TMP_DIR/database-symlink-backup.out" 2>&1; then
    fail "backup accepted a symlinked SQLite database"
fi
grep -Eq 'symbolic link|symlink' "$TMP_DIR/database-symlink-backup.out" ||
    fail "SQLite symlink rejection was not reported"
rm -f "$TMP_DIR/live/oneimg-link.db"

ln "$TMP_DIR/live/oneimg.db" "$TMP_DIR/live/oneimg-hardlink.db"
if ONEIMG_DATABASE_URL="sqlite://$TMP_DIR/live/oneimg-hardlink.db" "$OPERATIONS" backup >"$TMP_DIR/database-hardlink-backup.out" 2>&1; then
    fail "backup accepted a hardlinked SQLite database"
fi
grep -q 'hardlink' "$TMP_DIR/database-hardlink-backup.out" ||
    fail "SQLite hardlink rejection was not reported"
rm -f "$TMP_DIR/live/oneimg-hardlink.db"

if ONEIMG_CUTOVER_COMMAND=true "$OPERATIONS" restore "$BACKUP" --cutover >"$TMP_DIR/cutover.out" 2>&1; then
    fail "cutover proceeded without explicit confirmation"
fi
grep -q 'ONEIMG_CONFIRM_CUTOVER' "$TMP_DIR/cutover.out" || fail "cutover confirmation gate is missing"
[[ "$LIVE_HASH_BEFORE" == "$(sha256sum "$TMP_DIR/live/oneimg.db" | awk '{print $1}')" ]] ||
    fail "refused cutover changed the live database"

REAL_PYTHON="$(command -v python3)"
export REAL_PYTHON
cat > "$TMP_DIR/bin/python3" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
if [[ -n "${PYTHON_ARGV_FILE:-}" ]]; then
    printf '%s\n' "$@" >> "$PYTHON_ARGV_FILE"
fi
exec "$REAL_PYTHON" "$@"
EOF
chmod 755 "$TMP_DIR/bin/python3"

cat > "$TMP_DIR/bin/mysqldump" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$@" > "$MYSQLDUMP_ARGS_FILE"
printf '%s\n' '-- MySQL dump' 'CREATE TABLE example (id INT);'
EOF
chmod 755 "$TMP_DIR/bin/mysqldump"
cat > "$TMP_DIR/bin/mysql" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'photo-1\tphoto.txt\t11\t\n'
EOF
chmod 755 "$TMP_DIR/bin/mysql"
MYSQL_BACKUP="$(PATH="$TMP_DIR/bin:$PATH" PYTHON_ARGV_FILE="$TMP_DIR/python.args" \
    MYSQLDUMP_ARGS_FILE="$TMP_DIR/mysqldump.args" \
    ONEIMG_DATABASE_URL='mysql://oneimg:secret@db.example:3306/oneimg' \
    ONEIMG_MYSQLDUMP="$TMP_DIR/bin/mysqldump" "$OPERATIONS" backup)"
if grep -F 'secret' "$TMP_DIR/python.args" || grep -F 'mysql://' "$TMP_DIR/python.args"; then
    fail "MySQL URL credentials appeared in python argv"
fi
if grep -F 'secret' "$TMP_DIR/mysqldump.args"; then
    fail "MySQL password appeared in mysqldump argv"
fi
grep -Fx -- '--single-transaction' "$TMP_DIR/mysqldump.args" >/dev/null ||
    fail "Oracle MySQL dump omits --single-transaction"
grep -Fx -- '--host=db.example' "$TMP_DIR/mysqldump.args" >/dev/null || fail "MySQL host was not parsed"
grep -Fx -- 'oneimg' "$TMP_DIR/mysqldump.args" >/dev/null || fail "MySQL database was not passed"
(cd "$MYSQL_BACKUP" && sha256sum -c SHA256SUMS >/dev/null) || fail "MySQL manifest does not verify"

cat > "$TMP_DIR/bin/mysql" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$@" >> "$MYSQL_CALLS_FILE"
import=0
query=0
for arg in "$@"; do
    if [[ "$arg" == '--one-database' ]]; then
        import=1
    fi
    if [[ "$arg" == '-e' ]]; then
        query=1
    fi
done
if [[ "$import" == 1 ]]; then
    cat > "$MYSQL_IMPORT_FILE"
    printf 'ready' > "$MYSQL_STATE_FILE"
elif [[ "$query" == 0 ]]; then
    cat > "$MYSQL_DROP_FILE"
    if [[ "${MYSQL_DROP_FAIL:-0}" == 1 ]]; then
        exit 1
    fi
    rm -f "$MYSQL_STATE_FILE"
else
    sql=""
    previous=""
    for arg in "$@"; do
        if [[ "$previous" == "-e" ]]; then
            sql="$arg"
        fi
        previous="$arg"
    done
    if [[ "$sql" == *"FROM photos"* || "$sql" == *"FROM photo_trash"* ]]; then
        printf 'photo-1\tphoto.txt\t11\t\n'
    elif [[ "$sql" == *"photo_trash"* ]]; then
        printf 'photo_trash\n'
    elif [[ -f "$MYSQL_STATE_FILE" ]]; then
        printf 'example\n'
    fi
fi
EOF
chmod 755 "$TMP_DIR/bin/mysql"
ONEIMG_DATABASE_URL='mysql://oneimg:secret@db.example:3306/oneimg' \
    ONEIMG_SCRATCH_DATABASE_URL='mysql://oneimg:secret@scratch.example:3306/oneimg_scratch' \
    ONEIMG_MYSQL_CLIENT="$TMP_DIR/bin/mysql" MYSQL_CALLS_FILE="$TMP_DIR/mysql.calls" \
    MYSQL_IMPORT_FILE="$TMP_DIR/mysql-import.sql" MYSQL_STATE_FILE="$TMP_DIR/mysql.state" \
    MYSQL_DROP_FILE="$TMP_DIR/mysql-drop.sql" PATH="$TMP_DIR/bin:$PATH" \
    PYTHON_ARGV_FILE="$TMP_DIR/python.args" \
    "$OPERATIONS" restore "$MYSQL_BACKUP" > "$TMP_DIR/mysql-restore.out"
if grep -q 'db.example' "$TMP_DIR/mysql.calls"; then
    fail "MySQL scratch restore contacted the live host"
fi
grep -q 'scratch.example' "$TMP_DIR/mysql.calls" || fail "MySQL scratch host was not used"
grep -q 'CREATE TABLE example' "$TMP_DIR/mysql-import.sql" || fail "MySQL scratch import was empty"
grep -q 'DROP DATABASE IF EXISTS' "$TMP_DIR/mysql-drop.sql" ||
    fail "KEEP_SCRATCH=0 did not drop the MySQL scratch database"
grep -q 'oneimg_scratch' "$TMP_DIR/mysql-drop.sql" ||
    fail "MySQL scratch cleanup targeted the wrong database"
if grep -F 'secret' "$TMP_DIR/python.args"; then
    fail "MySQL restore exposed URL credentials in python argv"
fi

if ONEIMG_DATABASE_URL='mysql://oneimg:secret@db.example:3306/oneimg' \
    ONEIMG_SCRATCH_DATABASE_URL='mysql://oneimg:secret@scratch.example:3306/oneimg_scratch' \
    ONEIMG_MYSQL_CLIENT="$TMP_DIR/bin/mysql" MYSQL_CALLS_FILE="$TMP_DIR/mysql-failure.calls" \
    MYSQL_IMPORT_FILE="$TMP_DIR/mysql-failure-import.sql" \
    MYSQL_STATE_FILE="$TMP_DIR/mysql-failure.state" \
    MYSQL_DROP_FILE="$TMP_DIR/mysql-failure-drop.sql" MYSQL_DROP_FAIL=1 \
    PATH="$TMP_DIR/bin:$PATH" PYTHON_ARGV_FILE="$TMP_DIR/python-failure.args" \
    ONEIMG_KEEP_SCRATCH=0 "$OPERATIONS" restore "$MYSQL_BACKUP" \
    >"$TMP_DIR/mysql-cleanup-failure.out" 2>&1; then
    fail "MySQL scratch cleanup failure was masked"
fi
grep -q 'MySQL scratch database cleanup failed' "$TMP_DIR/mysql-cleanup-failure.out" ||
    fail "MySQL scratch cleanup failure was not reported"

cat > "$TMP_DIR/bin/quiesce-hook" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'quiesce:%s\n' "$ONEIMG_OPERATIONS_ACTION" >> "$ORDER_FILE"
printf 'stopped\n' > "$WRITER_STATE"
find "$ONEIMG_BACKUP_DIR" -mindepth 1 -maxdepth 1 -type d -name 'backup-*' |
    wc -l | tr -d ' ' > "$BACKUP_COUNT_BEFORE"
EOF
chmod 755 "$TMP_DIR/bin/quiesce-hook"

cat > "$TMP_DIR/bin/writers-stopped-hook" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'check:%s\n' "$ONEIMG_OPERATIONS_PHASE" >> "$ORDER_FILE"
[[ -f "$WRITER_STATE" ]]
if [[ "${FAIL_WRITER_CHECK_PHASE:-}" == "$ONEIMG_OPERATIONS_PHASE" ]]; then
    exit 1
fi
current_count="$(find "$ONEIMG_BACKUP_DIR" -mindepth 1 -maxdepth 1 -type d -name 'backup-*' | wc -l | tr -d ' ')"
before_count="$(cat "$BACKUP_COUNT_BEFORE")"
if [[ "$ONEIMG_OPERATIONS_PHASE" == pre-backup ]]; then
    [[ "$current_count" == "$before_count" ]]
elif [[ "$ONEIMG_OPERATIONS_PHASE" == post-backup ]]; then
    [[ "$current_count" -eq "$((before_count + 1))" ]]
    [[ -n "${ONEIMG_OPERATIONS_BACKUP:-}" && -f "$ONEIMG_OPERATIONS_BACKUP/SHA256SUMS" ]]
fi
EOF
chmod 755 "$TMP_DIR/bin/writers-stopped-hook"

cat > "$TMP_DIR/bin/unexpected-hook" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf 'deploy:unexpected\n' >> "$ORDER_FILE"
EOF
chmod 755 "$TMP_DIR/bin/unexpected-hook"

cat > "$TMP_DIR/bin/rollback-hook" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
[[ -f "$ONEIMG_ROLLBACK_BACKUP/SHA256SUMS" ]]
[[ -f "$ONEIMG_PRE_ROLLBACK_BACKUP/SHA256SUMS" ]]
[[ "$ONEIMG_OPERATIONS_PHASE" == apply ]]
[[ -f "$WRITER_STATE" ]]
printf 'deploy:rollback\n' >> "$ORDER_FILE"
printf '%s' "$ONEIMG_TARGET_VERSION" > "$ROLLBACK_MARKER"
rm -f "$WRITER_STATE"
EOF
chmod 755 "$TMP_DIR/bin/rollback-hook"
: > "$TMP_DIR/rollback.order"
ONEIMG_ROLLBACK_COMMAND="$TMP_DIR/bin/rollback-hook" \
    ONEIMG_QUIESCE_COMMAND="$TMP_DIR/bin/quiesce-hook" \
    ONEIMG_WRITERS_STOPPED_COMMAND="$TMP_DIR/bin/writers-stopped-hook" \
    ONEIMG_CONFIRM_ROLLBACK=v2.5.0 ROLLBACK_MARKER="$TMP_DIR/rollback.version" \
    ORDER_FILE="$TMP_DIR/rollback.order" WRITER_STATE="$TMP_DIR/rollback.writer" \
    BACKUP_COUNT_BEFORE="$TMP_DIR/rollback.count" \
    "$OPERATIONS" rollback "$BACKUP" v2.5.0
[[ "$(cat "$TMP_DIR/rollback.version")" == v2.5.0 ]] || fail "rollback hook did not run"
[[ "$(cat "$TMP_DIR/rollback.order")" == $'quiesce:rollback\ncheck:pre-backup\ncheck:post-backup\ndeploy:rollback' ]] ||
    fail "rollback backup was not quiesced and verified in order"
(cd "$BACKUP" && sha256sum -c SHA256SUMS >/dev/null) || fail "rollback discarded its source backup"

cat > "$TMP_DIR/bin/upgrade-hook" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
[[ -f "$ONEIMG_PRE_UPGRADE_BACKUP/SHA256SUMS" ]]
[[ "$ONEIMG_OPERATIONS_PHASE" == apply ]]
[[ -f "$WRITER_STATE" ]]
printf 'deploy:upgrade\n' >> "$ORDER_FILE"
printf '%s' "$ONEIMG_TARGET_VERSION" > "$UPGRADE_MARKER"
rm -f "$WRITER_STATE"
EOF
chmod 755 "$TMP_DIR/bin/upgrade-hook"
: > "$TMP_DIR/upgrade.order"
ONEIMG_UPGRADE_COMMAND="$TMP_DIR/bin/upgrade-hook" \
    ONEIMG_QUIESCE_COMMAND="$TMP_DIR/bin/quiesce-hook" \
    ONEIMG_WRITERS_STOPPED_COMMAND="$TMP_DIR/bin/writers-stopped-hook" \
    ONEIMG_CONFIRM_UPGRADE=v2.6.0 UPGRADE_MARKER="$TMP_DIR/upgrade.version" \
    ORDER_FILE="$TMP_DIR/upgrade.order" WRITER_STATE="$TMP_DIR/upgrade.writer" \
    BACKUP_COUNT_BEFORE="$TMP_DIR/upgrade.count" \
    "$OPERATIONS" upgrade v2.6.0
[[ "$(cat "$TMP_DIR/upgrade.version")" == v2.6.0 ]] || fail "upgrade hook did not run"
[[ "$(cat "$TMP_DIR/upgrade.order")" == $'quiesce:upgrade\ncheck:pre-backup\ncheck:post-backup\ndeploy:upgrade' ]] ||
    fail "upgrade backup was not quiesced and verified in order"

cat > "$TMP_DIR/bin/cutover-hook" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
[[ -f "$ONEIMG_RESTORE_SCRATCH/db/oneimg.db" ]]
[[ -f "$ONEIMG_RESTORE_BACKUP/SHA256SUMS" ]]
[[ -f "$ONEIMG_PRE_CUTOVER_BACKUP/SHA256SUMS" ]]
[[ "$ONEIMG_OPERATIONS_PHASE" == apply ]]
[[ -f "$WRITER_STATE" ]]
printf 'deploy:cutover\n' >> "$ORDER_FILE"
rm -f "$WRITER_STATE"
EOF
chmod 755 "$TMP_DIR/bin/cutover-hook"
: > "$TMP_DIR/cutover.order"
ONEIMG_CUTOVER_COMMAND="$TMP_DIR/bin/cutover-hook" \
    ONEIMG_QUIESCE_COMMAND="$TMP_DIR/bin/quiesce-hook" \
    ONEIMG_WRITERS_STOPPED_COMMAND="$TMP_DIR/bin/writers-stopped-hook" \
    ONEIMG_CONFIRM_CUTOVER="$BACKUP" \
    ORDER_FILE="$TMP_DIR/cutover.order" WRITER_STATE="$TMP_DIR/cutover.writer" \
    BACKUP_COUNT_BEFORE="$TMP_DIR/cutover.count" \
    "$OPERATIONS" restore "$BACKUP" --cutover > "$TMP_DIR/cutover-success.out"
[[ "$(cat "$TMP_DIR/cutover.order")" == $'quiesce:cutover\ncheck:pre-backup\ncheck:post-backup\ndeploy:cutover' ]] ||
    fail "cutover backup was not quiesced and verified in order"

: > "$TMP_DIR/missing-check.order"
if ONEIMG_UPGRADE_COMMAND="$TMP_DIR/bin/unexpected-hook" \
    ONEIMG_QUIESCE_COMMAND="$TMP_DIR/bin/quiesce-hook" \
    ONEIMG_CONFIRM_UPGRADE=v2.6.1 ORDER_FILE="$TMP_DIR/missing-check.order" \
    WRITER_STATE="$TMP_DIR/missing-check.writer" BACKUP_COUNT_BEFORE="$TMP_DIR/missing-check.count" \
    "$OPERATIONS" upgrade v2.6.1 >"$TMP_DIR/missing-check.out" 2>&1; then
    fail "upgrade proceeded without a writers-stopped check"
fi
grep -q 'ONEIMG_WRITERS_STOPPED_COMMAND' "$TMP_DIR/missing-check.out" ||
    fail "missing writers-stopped check was not reported"
[[ ! -s "$TMP_DIR/missing-check.order" ]] || fail "missing check ran a live hook"

: > "$TMP_DIR/pre-check-failure.order"
PRE_FAILURE_COUNT_BEFORE="$(find "$ONEIMG_BACKUP_DIR" -mindepth 1 -maxdepth 1 -type d -name 'backup-*' | wc -l | tr -d ' ')"
if ONEIMG_UPGRADE_COMMAND="$TMP_DIR/bin/unexpected-hook" \
    ONEIMG_QUIESCE_COMMAND="$TMP_DIR/bin/quiesce-hook" \
    ONEIMG_WRITERS_STOPPED_COMMAND="$TMP_DIR/bin/writers-stopped-hook" \
    ONEIMG_CONFIRM_UPGRADE=v2.6.1 FAIL_WRITER_CHECK_PHASE=pre-backup \
    ORDER_FILE="$TMP_DIR/pre-check-failure.order" WRITER_STATE="$TMP_DIR/pre-check-failure.writer" \
    BACKUP_COUNT_BEFORE="$TMP_DIR/pre-check-failure.count" \
    "$OPERATIONS" upgrade v2.6.1 >"$TMP_DIR/pre-check-failure.out" 2>&1; then
    fail "upgrade proceeded while writers were running"
fi
grep -q 'writers are not stopped' "$TMP_DIR/pre-check-failure.out" ||
    fail "pre-backup writer failure was not reported"
[[ "$(find "$ONEIMG_BACKUP_DIR" -mindepth 1 -maxdepth 1 -type d -name 'backup-*' | wc -l | tr -d ' ')" == "$PRE_FAILURE_COUNT_BEFORE" ]] ||
    fail "pre-backup writer failure created a backup"
[[ "$(cat "$TMP_DIR/pre-check-failure.order")" == $'quiesce:upgrade\ncheck:pre-backup' ]] ||
    fail "pre-backup failure did not stop before snapshot and deployment"

: > "$TMP_DIR/post-check-failure.order"
POST_FAILURE_COUNT_BEFORE="$(find "$ONEIMG_BACKUP_DIR" -mindepth 1 -maxdepth 1 -type d -name 'backup-*' | wc -l | tr -d ' ')"
if ONEIMG_UPGRADE_COMMAND="$TMP_DIR/bin/unexpected-hook" \
    ONEIMG_QUIESCE_COMMAND="$TMP_DIR/bin/quiesce-hook" \
    ONEIMG_WRITERS_STOPPED_COMMAND="$TMP_DIR/bin/writers-stopped-hook" \
    ONEIMG_CONFIRM_UPGRADE=v2.6.1 FAIL_WRITER_CHECK_PHASE=post-backup \
    ORDER_FILE="$TMP_DIR/post-check-failure.order" WRITER_STATE="$TMP_DIR/post-check-failure.writer" \
    BACKUP_COUNT_BEFORE="$TMP_DIR/post-check-failure.count" \
    "$OPERATIONS" upgrade v2.6.1 >"$TMP_DIR/post-check-failure.out" 2>&1; then
    fail "upgrade accepted a backup after writers restarted"
fi
grep -q 'inconsistent backup was discarded' "$TMP_DIR/post-check-failure.out" ||
    fail "post-backup writer failure was not reported"
[[ "$(find "$ONEIMG_BACKUP_DIR" -mindepth 1 -maxdepth 1 -type d -name 'backup-*' | wc -l | tr -d ' ')" == "$POST_FAILURE_COUNT_BEFORE" ]] ||
    fail "post-backup writer failure retained an inconsistent backup"
[[ "$(cat "$TMP_DIR/post-check-failure.order")" == $'quiesce:upgrade\ncheck:pre-backup\ncheck:post-backup' ]] ||
    fail "post-backup failure did not stop before deployment"

cat > "$TMP_DIR/bin/curl" <<'EOF'
#!/usr/bin/env bash
set -u
output=""
url=""
if [[ -n "${CURL_ARGS_FILE:-}" ]]; then
    printf '%s\n' "$@" > "$CURL_ARGS_FILE"
fi
while [[ $# -gt 0 ]]; do
    case "$1" in
        -o) output="$2"; shift 2 ;;
        -H)
            if [[ "$2" == @* && -n "${CURL_HEADERS_FILE:-}" ]]; then
                cat "${2#@}" >> "$CURL_HEADERS_FILE"
            fi
            shift 2
            ;;
        --connect-timeout|--max-time) shift 2 ;;
        -fsS) shift ;;
        http://*|https://*) url="$1"; shift ;;
        *) shift ;;
    esac
done
case "$url" in
    */ready) printf '%s' '{"ready":true,"database":"ok"}' > "$output" ;;
    */health) printf '%s' '{"status":"ok","version":"2.6.0"}' > "$output" ;;
    */internal/v1/admin/stats) printf '%s' '{"queued_jobs":1,"failed_jobs":0}' > "$output" ;;
    *) exit 1 ;;
esac
EOF
chmod 755 "$TMP_DIR/bin/curl"
PATH="$TMP_DIR/bin:$PATH" ONEIMG_BASE_URL=http://mock ONEIMG_ADMIN_TOKEN=token \
    ONEIMG_EXPECTED_VERSION=2.6.0 ONEIMG_SCHEDULER_CHECK=true ONEIMG_WORKER_CHECK=true \
    CURL_ARGS_FILE="$TMP_DIR/curl.args" CURL_HEADERS_FILE="$TMP_DIR/curl.headers" \
    "$OPERATIONS" monitor "$BACKUP" > "$TMP_DIR/monitor.out"
for check in readiness version scheduler worker queue 'backup recoverability'; do
    grep -q "PASS $check" "$TMP_DIR/monitor.out" || fail "monitor omitted $check"
done
if grep -F 'Bearer token' "$TMP_DIR/curl.args"; then
    fail "admin bearer token appeared in curl argv"
fi
grep -F 'Authorization: Bearer token' "$TMP_DIR/curl.headers" >/dev/null ||
    fail "admin authorization header was not sent through the header file"

cp -a "$BACKUP" "$TMP_DIR/unrecoverable-backup"
printf 'not-a-sqlite-database' > "$TMP_DIR/unrecoverable-backup/database.sqlite3"
(cd "$TMP_DIR/unrecoverable-backup" && \
    sha256sum backup-meta.env database.sqlite3 uploads.tar.gz config.tar.gz > SHA256SUMS)
if PATH="$TMP_DIR/bin:$PATH" ONEIMG_BASE_URL=http://mock \
    ONEIMG_EXPECTED_VERSION=2.6.0 ONEIMG_SCHEDULER_CHECK=true \
    ONEIMG_WORKER_CHECK=true ONEIMG_QUEUE_CHECK=true \
    "$OPERATIONS" monitor "$TMP_DIR/unrecoverable-backup" >"$TMP_DIR/unrecoverable-monitor.out" 2>&1; then
    fail "monitor masked a backup recovery failure"
fi
grep -q 'FAIL backup recoverability' "$TMP_DIR/unrecoverable-monitor.out" ||
    fail "monitor did not report the recovery failure"

SCHEDULER_LOG="$TMP_DIR/scheduler.log"
write_scheduler_log() {
    python3 - "$SCHEDULER_LOG" "$1" <<'PY'
import datetime
import json
import sys

path, state = sys.argv[1:]
timestamp = datetime.datetime.now(datetime.timezone.utc).isoformat().replace("+00:00", "Z")
if state == "stale":
    timestamp = "2000-01-01T00:00:00Z"
message = "scheduler tick failed" if state == "failed" else "scheduler cleanup completed"
with open(path, "w", encoding="utf-8") as output:
    output.write(json.dumps({"timestamp": timestamp, "fields": {"message": message}}) + "\n")
PY
}

bash -c 'exec -a oneimg-scheduler sleep 30' &
SCHEDULER_PID=$!
write_scheduler_log fresh
PATH="$TMP_DIR/bin:$PATH" ONEIMG_BASE_URL=http://mock \
    ONEIMG_EXPECTED_VERSION=2.6.0 ONEIMG_SCHEDULER_PID="$SCHEDULER_PID" \
    ONEIMG_SCHEDULER_LOG="$SCHEDULER_LOG" ONEIMG_WORKER_CHECK=true \
    ONEIMG_QUEUE_CHECK=true "$OPERATIONS" monitor "$BACKUP" >"$TMP_DIR/scheduler-fresh.out" 2>&1
grep -q 'PASS scheduler' "$TMP_DIR/scheduler-fresh.out" || fail "fresh scheduler tick was rejected"

write_scheduler_log stale
if PATH="$TMP_DIR/bin:$PATH" ONEIMG_BASE_URL=http://mock \
    ONEIMG_EXPECTED_VERSION=2.6.0 ONEIMG_SCHEDULER_PID="$SCHEDULER_PID" \
    ONEIMG_SCHEDULER_LOG="$SCHEDULER_LOG" ONEIMG_WORKER_CHECK=true \
    ONEIMG_QUEUE_CHECK=true "$OPERATIONS" monitor "$BACKUP" >"$TMP_DIR/scheduler-stale.out" 2>&1; then
    fail "monitor accepted a stale scheduler tick"
fi
grep -q 'FAIL scheduler' "$TMP_DIR/scheduler-stale.out" || fail "stale scheduler failure was not reported"

write_scheduler_log fresh
if PATH="$TMP_DIR/bin:$PATH" ONEIMG_BASE_URL=http://mock \
    ONEIMG_EXPECTED_VERSION=2.6.0 ONEIMG_SCHEDULER_PID=99999999 \
    ONEIMG_SCHEDULER_LOG="$SCHEDULER_LOG" ONEIMG_WORKER_CHECK=true \
    ONEIMG_QUEUE_CHECK=true "$OPERATIONS" monitor "$BACKUP" >"$TMP_DIR/scheduler-dead.out" 2>&1; then
    fail "monitor accepted a fresh log without a scheduler process"
fi
grep -q 'FAIL scheduler' "$TMP_DIR/scheduler-dead.out" || fail "scheduler process failure was not reported"

sleep 30 &
UNRELATED_PID=$!
write_scheduler_log fresh
if PATH="$TMP_DIR/bin:$PATH" ONEIMG_BASE_URL=http://mock \
    ONEIMG_EXPECTED_VERSION=2.6.0 ONEIMG_SCHEDULER_PID="$UNRELATED_PID" \
    ONEIMG_SCHEDULER_LOG="$SCHEDULER_LOG" ONEIMG_WORKER_CHECK=true \
    ONEIMG_QUEUE_CHECK=true "$OPERATIONS" monitor "$BACKUP" >"$TMP_DIR/scheduler-wrong-process.out" 2>&1; then
    fail "monitor accepted an unrelated process as the scheduler"
fi
grep -q 'FAIL scheduler' "$TMP_DIR/scheduler-wrong-process.out" ||
    fail "scheduler identity failure was not reported"
kill "$UNRELATED_PID" 2>/dev/null
wait "$UNRELATED_PID" 2>/dev/null || true
UNRELATED_PID=""

write_scheduler_log failed
if PATH="$TMP_DIR/bin:$PATH" ONEIMG_BASE_URL=http://mock \
    ONEIMG_EXPECTED_VERSION=2.6.0 ONEIMG_SCHEDULER_PID="$SCHEDULER_PID" \
    ONEIMG_SCHEDULER_LOG="$SCHEDULER_LOG" ONEIMG_WORKER_CHECK=true \
    ONEIMG_QUEUE_CHECK=true "$OPERATIONS" monitor "$BACKUP" >"$TMP_DIR/scheduler-failed.out" 2>&1; then
    fail "monitor accepted a failed scheduler tick"
fi
grep -q 'FAIL scheduler' "$TMP_DIR/scheduler-failed.out" || fail "scheduler tick failure was not reported"

kill "$SCHEDULER_PID" 2>/dev/null
wait "$SCHEDULER_PID" 2>/dev/null || true
SCHEDULER_PID=""

printf 'Operations automation tests passed\n'
