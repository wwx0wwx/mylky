#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
umask 077

DATABASE_URL="${ONEIMG_DATABASE_URL:-sqlite://data/oneimg.db}"
UPLOAD_DIR="${ONEIMG_UPLOAD_DIR:-data/uploads}"
CONFIG_DIR="${ONEIMG_CONFIG_DIR:-/etc/oneimg}"
CONFIG_FILE="${ONEIMG_CONFIG_FILE:-}"
BACKUP_ROOT="${ONEIMG_BACKUP_DIR:-$ROOT/backups}"
BASE_URL="${ONEIMG_BASE_URL:-http://127.0.0.1:18090}"
BASE_URL="${BASE_URL%/}"

WORK_DIR=""
MONITOR_DIR=""
SCRATCH_DIR=""
SCRATCH_KEEP=0
SCRATCH_MYSQL_URL=""
SCRATCH_MYSQL_LIVE_URL=""
SCRATCH_MYSQL_ACTIVE=0
LAST_BACKUP_DIR=""
BACKUP_KIND=""
BACKUP_DB_FILE=""
QUIESCE_COMMAND=""
MONITOR_FAILURES=0
PARSED_SCHEME=""
PARSED_USER=""
PARSED_PASSWORD=""
PARSED_HOST=""
PARSED_PORT=""
PARSED_NAME=""
MYSQL_BASE_ARGS=()

log() {
    printf 'operations: %s\n' "$*" >&2
}

die() {
    log "ERROR: $*"
    exit 1
}

need() {
    command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

cleanup() {
    local status=$?
    trap - EXIT
    set +e
    if [[ "$SCRATCH_KEEP" != 1 && "$SCRATCH_MYSQL_ACTIVE" == 1 ]]; then
        if ! cleanup_mysql_scratch; then
            log "ERROR: MySQL scratch database cleanup failed"
            if [[ "$status" -eq 0 ]]; then
                status=1
            fi
        fi
    fi
    if [[ -n "$WORK_DIR" && -d "$WORK_DIR" ]]; then
        rm -rf -- "$WORK_DIR"
    fi
    if [[ -n "$MONITOR_DIR" && -d "$MONITOR_DIR" ]]; then
        rm -rf -- "$MONITOR_DIR"
    fi
    if [[ "$SCRATCH_KEEP" != 1 && -n "$SCRATCH_DIR" && -d "$SCRATCH_DIR" ]]; then
        rm -rf -- "$SCRATCH_DIR"
    fi
    exit "$status"
}
trap cleanup EXIT

usage() {
    cat <<'EOF'
Usage:
  scripts/operations.sh backup
  scripts/operations.sh restore BACKUP_DIR [--cutover]
  scripts/operations.sh upgrade VERSION
  scripts/operations.sh rollback BACKUP_DIR VERSION
  scripts/operations.sh monitor [BACKUP_DIR]

Live cutover, upgrade, and rollback require explicit confirmation and a
deployment-specific command hook, a quiesce hook, and a writers-stopped check.
Restore without --cutover only writes to scratch space. See docs/operations.md
for the environment contract.
EOF
}

confirm_action() {
    local action="$1"
    local expected="$2"
    local actual="$3"
    local variable="$4"
    local reply=""

    if [[ -n "$actual" ]]; then
        [[ "$actual" == "$expected" ]] ||
            die "$action confirmation mismatch; set $variable to the exact requested value"
        return 0
    fi
    [[ -t 0 ]] || die "$action requires explicit confirmation via $variable"
    if ! read -r -p "Type '$expected' to confirm $action: " reply; then
        die "$action confirmation was not provided"
    fi
    [[ "$reply" == "$expected" ]] || die "$action confirmation mismatch"
}

sqlite_path_from_url() {
    local url="$1"
    local path=""
    [[ "$url" == sqlite://* ]] || return 1
    path="${url#sqlite://}"
    path="${path%%\?*}"
    [[ -n "$path" && "$path" != *':memory:'* ]] || return 1
    printf '%s\n' "$path"
}

parse_mysql_url() {
    local url="$1"
    local parsed=""
    need python3
    if ! parsed="$(ONEIMG_OPERATIONS_MYSQL_URL="$url" python3 - <<'PY'
import os
import sys
from urllib.parse import unquote, urlsplit

try:
    url = urlsplit(os.environ["ONEIMG_OPERATIONS_MYSQL_URL"])
    if url.scheme not in ("mysql", "mariadb") or not url.hostname:
        raise ValueError
    if url.query or url.fragment:
        raise ValueError
    name = unquote(url.path.lstrip("/"), errors="strict")
    if not name or "/" in name:
        raise ValueError
    fields = [
        url.scheme,
        unquote(url.username or "", errors="strict"),
        unquote(url.password or "", errors="strict"),
        url.hostname,
        str(url.port or 3306),
        name,
    ]
    if any(any(ord(character) < 32 for character in field) for field in fields):
        raise ValueError
except (ValueError, UnicodeError):
    sys.exit("invalid MySQL URL")
sys.stdout.write("\x1f".join(fields))
PY
    )"; then
        log "invalid MySQL URL; use mysql://user:password@host:3306/database"
        return 1
    fi
    IFS=$'\x1f' read -r PARSED_SCHEME PARSED_USER PARSED_PASSWORD PARSED_HOST PARSED_PORT PARSED_NAME <<< "$parsed"
}

assert_safe_source() {
    local source="$1"
    local label="$2"
    need python3
    python3 - "$source" "$label" <<'PY'
import os
import stat
import sys

source, label = sys.argv[1:]

def check(path, info):
    if stat.S_ISLNK(info.st_mode):
        raise SystemExit(f"{label} source contains a symbolic link: {path}")
    if stat.S_ISDIR(info.st_mode):
        return
    if not stat.S_ISREG(info.st_mode):
        raise SystemExit(f"{label} source contains a special file: {path}")
    if info.st_nlink != 1:
        raise SystemExit(f"{label} source contains a hardlink: {path}")

try:
    root_info = os.lstat(source)
except OSError as error:
    raise SystemExit(f"{label} source cannot be inspected: {error}")
check(source, root_info)
if stat.S_ISDIR(root_info.st_mode):
    for current, directories, files in os.walk(source, followlinks=False):
        for name in directories + files:
            path = os.path.join(current, name)
            try:
                info = os.lstat(path)
            except OSError as error:
                raise SystemExit(f"{label} source cannot be inspected: {error}")
            check(path, info)
PY
}

cleanup_mysql_scratch() {
    local client="${ONEIMG_MYSQL_CLIENT:-mysql}"
    local live=""
    local quoted_name=""
    [[ "$SCRATCH_MYSQL_ACTIVE" == 1 ]] || return 0
    command -v python3 >/dev/null 2>&1 || {
        log "cannot clean MySQL scratch database without python3"
        return 1
    }
    command -v "$client" >/dev/null 2>&1 || {
        log "cannot clean MySQL scratch database without $client"
        return 1
    }
    parse_mysql_url "$SCRATCH_MYSQL_LIVE_URL" || {
        log "cannot revalidate the live MySQL URL during scratch cleanup"
        return 1
    }
    live="$PARSED_HOST|$PARSED_PORT|$PARSED_NAME"
    parse_mysql_url "$SCRATCH_MYSQL_URL" || {
        log "cannot revalidate the scratch MySQL URL during cleanup"
        return 1
    }
    [[ "$live" != "$PARSED_HOST|$PARSED_PORT|$PARSED_NAME" ]] || {
        log "refusing to clean a MySQL scratch database that matches the live database"
        return 1
    }
    mysql_base_args || return 1
    if ! quoted_name="$(ONEIMG_OPERATIONS_MYSQL_NAME="$PARSED_NAME" python3 - <<'PY'
import os
print(chr(96) + os.environ["ONEIMG_OPERATIONS_MYSQL_NAME"].replace(chr(96), chr(96) * 2) + chr(96))
PY
    )"; then
        log "cannot quote the scratch MySQL database name"
        return 1
    fi
    if printf 'DROP DATABASE IF EXISTS %s\n' "$quoted_name" |
        run_mysql "$client" --batch --skip-column-names; then
        SCRATCH_MYSQL_ACTIVE=0
        return 0
    fi
    return 1
}

mysql_base_args() {
    MYSQL_BASE_ARGS=()
    if [[ -n "${ONEIMG_MYSQL_DEFAULTS_FILE:-}" ]]; then
        [[ -f "$ONEIMG_MYSQL_DEFAULTS_FILE" ]] || {
            log "MySQL defaults file not found"
            return 1
        }
        MYSQL_BASE_ARGS+=("--defaults-extra-file=$ONEIMG_MYSQL_DEFAULTS_FILE")
    fi
    MYSQL_BASE_ARGS+=(
        "--host=$PARSED_HOST"
        "--port=$PARSED_PORT"
        "--user=$PARSED_USER"
    )
}

run_mysql() {
    local binary="$1"
    shift
    if [[ -n "${ONEIMG_MYSQL_DEFAULTS_FILE:-}" ]]; then
        "$binary" "${MYSQL_BASE_ARGS[@]}" "$@"
    else
        MYSQL_PWD="$PARSED_PASSWORD" "$binary" "${MYSQL_BASE_ARGS[@]}" "$@"
    fi
}

copy_sqlite_online() {
    local source="$1"
    local destination="$2"
    need python3
    python3 - "$source" "$destination" <<'PY'
import sqlite3
import sys
from pathlib import Path

source_path = Path(sys.argv[1]).resolve()
destination_path = Path(sys.argv[2])
source = sqlite3.connect(source_path.as_uri() + "?mode=ro", uri=True, timeout=30)
destination = sqlite3.connect(destination_path)
try:
    source.backup(destination)
    result = destination.execute("PRAGMA integrity_check").fetchone()
    if not result or result[0] != "ok":
        raise SystemExit("SQLite integrity check failed")
finally:
    destination.close()
    source.close()
PY
}

archive_directory() {
    local source="$1"
    local destination="$2"
    local label="$3"
    [[ -d "$source" && ! -L "$source" ]] || die "$label directory not found or is a symlink: $source"
    assert_safe_source "$source" "$label" ||
        die "$label source contains links, hardlinks, or special files"
    need tar
    tar -C "$source" -czf "$destination" . || die "$label archive creation failed"
}

write_upload_manifest() {
    local rows="$1"
    local rows_kind="$2"
    local output="$3"
    need python3
    python3 - "$UPLOAD_DIR" "$rows" "$rows_kind" "$output" <<'PY'
import hashlib
import json
import pathlib
import sqlite3
import sys

upload_root = pathlib.Path(sys.argv[1]).resolve()
rows_path = pathlib.Path(sys.argv[2])
rows_kind = sys.argv[3]
output = pathlib.Path(sys.argv[4])

if rows_kind == "sqlite":
    connection = sqlite3.connect(f"file:{rows_path}?mode=ro", uri=True)
    records = list(connection.execute(
        "SELECT id, path, size, thumbnail_path FROM photos"
    ))
    table = connection.execute(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'photo_trash'"
    ).fetchone()
    if table:
        records.extend(connection.execute(
            "SELECT id, path, size, thumbnail_path FROM photo_trash"
        ))
    connection.close()
else:
    records = []
    for line in rows_path.read_text().splitlines():
        values = line.split("\t")
        if len(values) != 4:
            raise SystemExit("upload record query returned an invalid row")
        records.append((values[0], values[1], int(values[2]), values[3] or None))

required = {}
for photo_id, path, size, thumbnail in records:
    for kind, object_path, expected_size in (
        ("original", path, int(size)),
        ("thumbnail", thumbnail, None),
    ):
        if not object_path:
            continue
        relative = pathlib.PurePosixPath(object_path)
        if (
            relative.is_absolute()
            or not relative.parts
            or any(part in ("", ".", "..") for part in relative.parts)
            or "\\" in object_path
            or "\x00" in object_path
        ):
            raise SystemExit(f"unsafe photo object path: {object_path}")
        candidate = upload_root.joinpath(*relative.parts)
        if candidate.is_symlink() or not candidate.is_file():
            raise SystemExit(f"photo file is missing or not regular: {object_path}")
        try:
            candidate.resolve().relative_to(upload_root)
        except ValueError:
            raise SystemExit(f"photo object escapes upload directory: {object_path}")
        actual_size = candidate.stat().st_size
        if expected_size is not None and actual_size != expected_size:
            raise SystemExit(
                f"photo file size mismatch for {object_path}: expected {expected_size}, got {actual_size}"
            )
        if actual_size <= 0:
            raise SystemExit(f"photo file is empty: {object_path}")
        digest = hashlib.sha256()
        with candidate.open("rb") as handle:
            for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                digest.update(chunk)
        item = {
            "kind": kind,
            "photo_id": photo_id,
            "path": object_path,
            "size": actual_size,
            "sha256": digest.hexdigest(),
        }
        previous = required.get(object_path)
        if previous is not None and previous != item:
            raise SystemExit(f"conflicting photo file records for {object_path}")
        required[object_path] = item

manifest = {"format": 1, "files": [required[path] for path in sorted(required)]}
output.write_text(json.dumps(manifest, sort_keys=True, separators=(",", ":")) + "\n")
PY
}

verify_restored_uploads() {
    local rows="$1"
    local rows_kind="$2"
    local manifest="$3"
    need python3
    python3 - "$UPLOAD_DIR" "$rows" "$rows_kind" "$manifest" <<'PY'
import hashlib
import json
import pathlib
import sqlite3
import sys

upload_root = pathlib.Path(sys.argv[1]).resolve()
rows_path = pathlib.Path(sys.argv[2])
rows_kind = sys.argv[3]
manifest_path = pathlib.Path(sys.argv[4])

if rows_kind == "sqlite":
    connection = sqlite3.connect(f"file:{rows_path}?mode=ro", uri=True)
    records = list(connection.execute(
        "SELECT id, path, size, thumbnail_path FROM photos"
    ))
    table = connection.execute(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'photo_trash'"
    ).fetchone()
    if table:
        records.extend(connection.execute(
            "SELECT id, path, size, thumbnail_path FROM photo_trash"
        ))
    connection.close()
else:
    records = []
    for line in rows_path.read_text().splitlines():
        values = line.split("\t")
        if len(values) != 4:
            raise SystemExit("restored upload record query returned an invalid row")
        records.append((values[0], values[1], int(values[2]), values[3] or None))

manifest = {}
if manifest_path.is_file():
    document = json.loads(manifest_path.read_text())
    if document.get("format") != 1 or not isinstance(document.get("files"), list):
        raise SystemExit("upload manifest has an unsupported format")
    manifest = {item["path"]: item for item in document["files"]}

required = {}
for photo_id, path, size, thumbnail in records:
    for kind, object_path, expected_size in (
        ("original", path, int(size)),
        ("thumbnail", thumbnail, None),
    ):
        if not object_path:
            continue
        relative = pathlib.PurePosixPath(object_path)
        if (
            relative.is_absolute()
            or not relative.parts
            or any(part in ("", ".", "..") for part in relative.parts)
            or "\\" in object_path
            or "\x00" in object_path
        ):
            raise SystemExit(f"restored database has an unsafe photo path: {object_path}")
        candidate = upload_root.joinpath(*relative.parts)
        if candidate.is_symlink() or not candidate.is_file():
            raise SystemExit(f"restored photo file is missing: {object_path}")
        try:
            candidate.resolve().relative_to(upload_root)
        except ValueError:
            raise SystemExit(f"restored photo escapes upload directory: {object_path}")
        actual_size = candidate.stat().st_size
        if expected_size is not None and actual_size != expected_size:
            raise SystemExit(
                f"restored photo size mismatch for {object_path}: expected {expected_size}, got {actual_size}"
            )
        if actual_size <= 0:
            raise SystemExit(f"restored photo file is empty: {object_path}")
        digest = hashlib.sha256()
        with candidate.open("rb") as handle:
            for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                digest.update(chunk)
        checksum = digest.hexdigest()
        entry = manifest.get(object_path)
        if manifest and entry is None:
            raise SystemExit(f"restored photo is absent from upload manifest: {object_path}")
        if entry is not None and (
            entry.get("sha256") != checksum
            or entry.get("size") != actual_size
            or entry.get("photo_id") != photo_id
            or entry.get("kind") != kind
        ):
            raise SystemExit(f"restored photo does not match upload manifest: {object_path}")
        required[object_path] = photo_id

for object_path in manifest:
    if object_path not in required:
        raise SystemExit(f"upload manifest contains a file with no restored photo record: {object_path}")
PY
}

query_mysql_upload_rows() {
    local output="$1"
    local client="${ONEIMG_MYSQL_CLIENT:-mysql}"
    local trash_table=""
    need "$client"
    mysql_base_args || die "cannot configure MySQL client"
    run_mysql "$client" --batch --skip-column-names \
        -e "SELECT id, path, size, COALESCE(thumbnail_path, '') FROM photos" \
        "$PARSED_NAME" > "$output" || die "cannot query photo files from MySQL"
    trash_table="$(run_mysql "$client" --batch --skip-column-names \
        -e "SHOW TABLES LIKE 'photo_trash'" "$PARSED_NAME")" ||
        die "cannot inspect MySQL photo trash table"
    if [[ "$trash_table" == "photo_trash" ]]; then
        run_mysql "$client" --batch --skip-column-names \
            -e "SELECT id, path, size, COALESCE(thumbnail_path, '') FROM photo_trash" \
            "$PARSED_NAME" >> "$output" ||
            die "cannot query trashed photo files from MySQL"
    fi
}

create_backup() {
    local kind=""
    local db_file=""
    local database_path=""
    local dump=""
    local final=""

    need sha256sum
    need tar
    mkdir -p "$BACKUP_ROOT"
    WORK_DIR="$(mktemp -d "$BACKUP_ROOT/.backup-XXXXXX")"

    case "$DATABASE_URL" in
        sqlite://*)
            kind="sqlite"
            db_file="database.sqlite3"
            database_path="$(sqlite_path_from_url "$DATABASE_URL")" ||
                die "SQLite backup requires a file-backed ONEIMG_DATABASE_URL"
            [[ -f "$database_path" && ! -L "$database_path" ]] ||
                die "SQLite database not found or is a symlink: $database_path"
            assert_safe_source "$database_path" "database" ||
                die "database source contains links, hardlinks, or special files"
            copy_sqlite_online "$database_path" "$WORK_DIR/$db_file"
            write_upload_manifest "$WORK_DIR/$db_file" sqlite "$WORK_DIR/upload-files.json"
            ;;
        mysql://*|mariadb://*)
            parse_mysql_url "$DATABASE_URL" || die "cannot parse ONEIMG_DATABASE_URL"
            kind="$PARSED_SCHEME"
            db_file="database.sql"
            if [[ "$kind" == mysql ]]; then
                dump="${ONEIMG_MYSQLDUMP:-mysqldump}"
            else
                dump="${ONEIMG_MARIADB_DUMP:-mariadb-dump}"
            fi
            need "$dump"
            mysql_base_args || die "cannot configure MySQL client"
            run_mysql "$dump" --single-transaction --quick --triggers --hex-blob \
                "$PARSED_NAME" > "$WORK_DIR/$db_file"
            [[ -s "$WORK_DIR/$db_file" ]] || die "MySQL dump is empty"
            query_mysql_upload_rows "$WORK_DIR/upload-files.tsv"
            write_upload_manifest "$WORK_DIR/upload-files.tsv" tsv "$WORK_DIR/upload-files.json"
            rm -f "$WORK_DIR/upload-files.tsv"
            ;;
        *)
            die "unsupported ONEIMG_DATABASE_URL scheme"
            ;;
    esac

    archive_directory "$UPLOAD_DIR" "$WORK_DIR/uploads.tar.gz" "uploads"
    if [[ -n "$CONFIG_FILE" ]]; then
        [[ -f "$CONFIG_FILE" && ! -L "$CONFIG_FILE" ]] ||
            die "config file not found or is a symlink: $CONFIG_FILE"
        assert_safe_source "$CONFIG_FILE" "config" ||
            die "config source contains links, hardlinks, or special files"
        tar -C "$(dirname "$CONFIG_FILE")" -czf "$WORK_DIR/config.tar.gz" \
            "$(basename "$CONFIG_FILE")" || die "config archive creation failed"
    else
        archive_directory "$CONFIG_DIR" "$WORK_DIR/config.tar.gz" "config"
    fi

    cat > "$WORK_DIR/backup-meta.env" <<EOF
FORMAT=1
CREATED_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)
DB_KIND=$kind
DB_FILE=$db_file
EOF
    (cd "$WORK_DIR" && sha256sum backup-meta.env "$db_file" uploads.tar.gz config.tar.gz upload-files.json > SHA256SUMS)

    final="$(mktemp -d "$BACKUP_ROOT/backup-$(date -u +%Y%m%dT%H%M%SZ)-XXXXXX")"
    rmdir "$final"
    mv -T "$WORK_DIR" "$final"
    WORK_DIR=""
    LAST_BACKUP_DIR="$final"
    log "backup created and retained at $final"
}

require_quiesce_hooks() {
    if [[ -n "${ONEIMG_QUIESCE_COMMAND:-}" && -n "${ONEIMG_PRE_BACKUP_COMMAND:-}" ]]; then
        die "set only one of ONEIMG_QUIESCE_COMMAND or ONEIMG_PRE_BACKUP_COMMAND"
    fi
    QUIESCE_COMMAND="${ONEIMG_QUIESCE_COMMAND:-${ONEIMG_PRE_BACKUP_COMMAND:-}}"
    [[ -n "$QUIESCE_COMMAND" ]] ||
        die "live backup requires ONEIMG_QUIESCE_COMMAND or ONEIMG_PRE_BACKUP_COMMAND"
    [[ -n "${ONEIMG_WRITERS_STOPPED_COMMAND:-}" ]] ||
        die "live backup requires ONEIMG_WRITERS_STOPPED_COMMAND"
}

check_writers_stopped() {
    local phase="$1"
    if ! ONEIMG_OPERATIONS_PHASE="$phase" bash -c "$ONEIMG_WRITERS_STOPPED_COMMAND"; then
        log "writers-stopped verification failed during $phase"
        return 1
    fi
}

discard_last_backup() {
    local directory="$LAST_BACKUP_DIR"
    [[ -n "$directory" ]] || return 0
    [[ "$directory" == "$BACKUP_ROOT"/backup-* && -d "$directory" ]] || {
        log "refusing to remove an unexpected backup path: $directory"
        return 1
    }
    rm -rf -- "$directory"
    LAST_BACKUP_DIR=""
    export ONEIMG_OPERATIONS_BACKUP=""
}

create_quiesced_backup() {
    local action="$1"
    require_quiesce_hooks
    export ONEIMG_OPERATIONS_ACTION="$action"
    export ONEIMG_OPERATIONS_BACKUP=""
    log "quiescing writers for $action backup"
    if ! ONEIMG_OPERATIONS_PHASE=quiesce bash -c "$QUIESCE_COMMAND"; then
        die "quiesce hook failed; no backup was created"
    fi
    if ! check_writers_stopped pre-backup; then
        die "writers are not stopped; backup aborted"
    fi
    create_backup
    export ONEIMG_OPERATIONS_BACKUP="$LAST_BACKUP_DIR"
    if ! check_writers_stopped post-backup; then
        if ! discard_last_backup; then
            log "ERROR: potentially inconsistent backup could not be discarded"
        fi
        die "writers started during backup; inconsistent backup was discarded"
    fi
    log "writers remained stopped throughout $action backup"
}

meta_value() {
    local directory="$1"
    local key="$2"
    awk -F= -v key="$key" '$1 == key {sub(/^[^=]*=/, ""); print; exit}' \
        "$directory/backup-meta.env"
}

verify_backup() {
    local directory="$1"
    local file=""
    [[ -d "$directory" && ! -L "$directory" ]] || die "backup directory not found or is a symlink: $directory"
    [[ -f "$directory/SHA256SUMS" ]] || die "backup manifest not found: $directory/SHA256SUMS"
    [[ -f "$directory/backup-meta.env" ]] || die "backup metadata not found"
    need sha256sum
    need tar
    assert_safe_source "$directory" "backup" ||
        die "backup contains links, hardlinks, or special files"
    if ! awk 'NF != 2 || $2 ~ /^\// || $2 ~ /(^|\/)\.\.(\/|$)/ {bad=1} END {exit bad ? 1 : 0}' \
        "$directory/SHA256SUMS"; then
        die "backup manifest contains an unsafe or invalid path"
    fi
    (cd "$directory" && sha256sum -c SHA256SUMS >/dev/null) ||
        die "backup SHA256 verification failed"
    BACKUP_KIND="$(meta_value "$directory" DB_KIND)"
    BACKUP_DB_FILE="$(meta_value "$directory" DB_FILE)"
    [[ "$BACKUP_KIND" =~ ^(sqlite|mysql|mariadb)$ ]] || die "invalid backup database kind"
    [[ "$BACKUP_DB_FILE" =~ ^[A-Za-z0-9._-]+$ ]] || die "invalid backup database filename"
    for file in backup-meta.env "$BACKUP_DB_FILE" uploads.tar.gz config.tar.gz; do
        [[ -s "$directory/$file" && ! -L "$directory/$file" ]] ||
            die "backup artifact missing, empty, or a symlink: $file"
        awk -v name="$file" '$2 == name {found=1} END {exit found ? 0 : 1}' \
            "$directory/SHA256SUMS" || die "backup manifest does not cover $file"
    done
    tar -tzf "$directory/uploads.tar.gz" >/dev/null || die "uploads archive is unreadable"
    tar -tzf "$directory/config.tar.gz" >/dev/null || die "config archive is unreadable"
    if [[ -e "$directory/upload-files.json" ]]; then
        [[ -s "$directory/upload-files.json" && ! -L "$directory/upload-files.json" ]] ||
            die "upload manifest is empty or a symlink"
        awk -v name="upload-files.json" '$2 == name {found=1} END {exit found ? 0 : 1}' \
            "$directory/SHA256SUMS" || die "backup manifest does not cover upload-files.json"
    fi
}

assert_backup_retained() {
    local directory="$1"
    [[ -f "$directory/SHA256SUMS" ]] ||
        die "backup was removed or its manifest is missing after the live hook: $directory"
    verify_backup "$directory"
}

validate_restore_target() {
    case "$DATABASE_URL" in
        sqlite://*)
            [[ "$BACKUP_KIND" == sqlite ]] || die "SQLite target cannot accept a $BACKUP_KIND backup"
            sqlite_path_from_url "$DATABASE_URL" >/dev/null ||
                die "restore target must be a file-backed SQLite database"
            ;;
        mysql://*)
            [[ "$BACKUP_KIND" == mysql ]] || die "MySQL target cannot accept a $BACKUP_KIND backup"
            ;;
        mariadb://*)
            [[ "$BACKUP_KIND" == mariadb ]] || die "MariaDB target cannot accept a $BACKUP_KIND backup"
            ;;
        *)
            die "unsupported restore target scheme"
            ;;
    esac
}

extract_archive() {
    local archive="$1"
    local destination="$2"
    need python3
    python3 - "$archive" "$destination" <<'PY'
import pathlib
import shutil
import sys
import tarfile

archive, destination = sys.argv[1:]
root = pathlib.Path(destination).resolve()
root.mkdir(parents=True, exist_ok=True)
with tarfile.open(archive, "r:gz") as bundle:
    members = bundle.getmembers()
    seen = set()
    for member in members:
        path = pathlib.PurePosixPath(member.name)
        if path.is_absolute() or ".." in path.parts:
            raise SystemExit("unsafe archive path")
        if not (member.isfile() or member.isdir()):
            raise SystemExit("archive links and special files are not accepted")
        normalized = str(path)
        if normalized in seen:
            raise SystemExit("duplicate archive path")
        seen.add(normalized)
    for member in members:
        path = pathlib.PurePosixPath(member.name)
        target = root.joinpath(*path.parts)
        if member.isdir():
            target.mkdir(parents=True, exist_ok=True)
            continue
        if not path.parts:
            raise SystemExit("invalid empty archive filename")
        target.parent.mkdir(parents=True, exist_ok=True)
        source = bundle.extractfile(member)
        if source is None:
            raise SystemExit("unreadable archive member")
        with source, open(target, "wb") as output:
            shutil.copyfileobj(source, output)
PY
}

restore_mysql_scratch() {
    local dump="$1"
    local client="${ONEIMG_MYSQL_CLIENT:-mysql}"
    local production=""
    local existing=""
    local tables=""
    [[ -n "${ONEIMG_SCRATCH_DATABASE_URL:-}" ]] ||
        die "MySQL restore requires ONEIMG_SCRATCH_DATABASE_URL; the live database was not touched"
    parse_mysql_url "$DATABASE_URL" || die "cannot parse live MySQL URL"
    production="$PARSED_HOST|$PARSED_PORT|$PARSED_NAME"
    parse_mysql_url "$ONEIMG_SCRATCH_DATABASE_URL" || die "cannot parse scratch MySQL URL"
    [[ "$PARSED_SCHEME" == "$BACKUP_KIND" ]] || die "scratch database scheme does not match backup"
    [[ "$production" != "$PARSED_HOST|$PARSED_PORT|$PARSED_NAME" ]] ||
        die "scratch database must differ from the live database"
    need "$client"
    mysql_base_args || die "cannot configure scratch MySQL client"
    if ! existing="$(run_mysql "$client" --batch --skip-column-names -e 'SHOW TABLES' "$PARSED_NAME")"; then
        die "cannot inspect scratch database"
    fi
    [[ -z "$existing" ]] || die "scratch database must be empty"
    SCRATCH_MYSQL_LIVE_URL="$DATABASE_URL"
    SCRATCH_MYSQL_URL="$ONEIMG_SCRATCH_DATABASE_URL"
    SCRATCH_MYSQL_ACTIVE=1
    run_mysql "$client" --one-database "$PARSED_NAME" < "$dump" ||
        die "scratch MySQL import failed; the live database was not touched"
    if ! tables="$(run_mysql "$client" --batch --skip-column-names -e 'SHOW TABLES' "$PARSED_NAME")"; then
        die "cannot verify scratch MySQL restore"
    fi
    [[ -n "$tables" ]] || die "scratch MySQL restore contains no tables"
}

restore_scratch() {
    local directory="$1"
    if [[ "${ONEIMG_KEEP_SCRATCH:-1}" == 0 ]]; then
        SCRATCH_KEEP=0
    else
        SCRATCH_KEEP=1
    fi
    SCRATCH_MYSQL_ACTIVE=0
    SCRATCH_MYSQL_URL=""
    SCRATCH_MYSQL_LIVE_URL=""
    verify_backup "$directory"
    validate_restore_target
    SCRATCH_DIR="$(mktemp -d "${TMPDIR:-/tmp}/oneimg-restore-XXXXXX")"
    mkdir -p "$SCRATCH_DIR/db" "$SCRATCH_DIR/uploads" "$SCRATCH_DIR/config"
    case "$BACKUP_KIND" in
        sqlite)
            copy_sqlite_online "$directory/$BACKUP_DB_FILE" "$SCRATCH_DIR/db/oneimg.db"
            ;;
        mysql|mariadb)
            restore_mysql_scratch "$directory/$BACKUP_DB_FILE"
            ;;
    esac
    extract_archive "$directory/uploads.tar.gz" "$SCRATCH_DIR/uploads"
    extract_archive "$directory/config.tar.gz" "$SCRATCH_DIR/config"
    case "$BACKUP_KIND" in
        sqlite)
            UPLOAD_DIR="$SCRATCH_DIR/uploads" verify_restored_uploads \
                "$SCRATCH_DIR/db/oneimg.db" sqlite "$directory/upload-files.json"
            ;;
        mysql|mariadb)
            MYSQL_RESTORE_ROWS="$(mktemp "${TMPDIR:-/tmp}/oneimg-mysql-files-XXXXXX")"
            query_mysql_upload_rows "$MYSQL_RESTORE_ROWS"
            UPLOAD_DIR="$SCRATCH_DIR/uploads" verify_restored_uploads \
                "$MYSQL_RESTORE_ROWS" tsv "$directory/upload-files.json"
            rm -f "$MYSQL_RESTORE_ROWS"
            ;;
    esac
    log "scratch restore verified at $SCRATCH_DIR; live data is unchanged"
}

cmd_backup() {
    [[ $# -eq 0 ]] || { usage; return 2; }
    create_backup
    printf '%s\n' "$LAST_BACKUP_DIR"
}

cmd_restore() {
    local directory="${1:-}"
    local cutover=0
    [[ -n "$directory" ]] || { usage; return 2; }
    shift
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --cutover) cutover=1 ;;
            *) usage; return 2 ;;
        esac
        shift
    done
    restore_scratch "$directory"
    printf 'SCRATCH_DIR=%s\n' "$SCRATCH_DIR"
    if [[ "$cutover" != 1 ]]; then
        log "scratch-only restore complete; no cutover was performed"
        return 0
    fi
    [[ -n "${ONEIMG_CUTOVER_COMMAND:-}" ]] ||
        die "cutover requires ONEIMG_CUTOVER_COMMAND; live data is unchanged"
    confirm_action "restore cutover" "$directory" "${ONEIMG_CONFIRM_CUTOVER:-}" ONEIMG_CONFIRM_CUTOVER
    export ONEIMG_RESTORE_SCRATCH="$SCRATCH_DIR"
    export ONEIMG_RESTORE_BACKUP="$directory"
    create_quiesced_backup cutover
    export ONEIMG_PRE_CUTOVER_BACKUP="$LAST_BACKUP_DIR"
    log "executing confirmed cutover hook; pre-cutover backup is $LAST_BACKUP_DIR"
    ONEIMG_OPERATIONS_PHASE=apply bash -c "$ONEIMG_CUTOVER_COMMAND"
    assert_backup_retained "$directory"
    assert_backup_retained "$LAST_BACKUP_DIR"
    log "cutover hook completed; run monitor before declaring recovery complete"
}

valid_version() {
    [[ "$1" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]]
}

cmd_upgrade() {
    local version="${1:-}"
    [[ $# -eq 1 ]] && valid_version "$version" || { usage; return 2; }
    [[ -n "${ONEIMG_UPGRADE_COMMAND:-}" ]] ||
        die "upgrade requires ONEIMG_UPGRADE_COMMAND; no live changes were made"
    confirm_action "upgrade to $version" "$version" "${ONEIMG_CONFIRM_UPGRADE:-}" ONEIMG_CONFIRM_UPGRADE
    export ONEIMG_TARGET_VERSION="$version"
    create_quiesced_backup upgrade
    export ONEIMG_PRE_UPGRADE_BACKUP="$LAST_BACKUP_DIR"
    log "executing confirmed upgrade hook; pre-upgrade backup is $LAST_BACKUP_DIR"
    ONEIMG_OPERATIONS_PHASE=apply bash -c "$ONEIMG_UPGRADE_COMMAND"
    assert_backup_retained "$LAST_BACKUP_DIR"
    log "upgrade hook completed; run monitor before declaring upgrade complete"
}

cmd_rollback() {
    local directory="${1:-}"
    local version="${2:-}"
    [[ $# -eq 2 ]] && valid_version "$version" || { usage; return 2; }
    [[ -n "${ONEIMG_ROLLBACK_COMMAND:-}" ]] ||
        die "rollback requires ONEIMG_ROLLBACK_COMMAND; no live changes were made"
    restore_scratch "$directory"
    confirm_action "rollback to $version using $directory" "$version" \
        "${ONEIMG_CONFIRM_ROLLBACK:-}" ONEIMG_CONFIRM_ROLLBACK
    export ONEIMG_ROLLBACK_BACKUP="$directory"
    export ONEIMG_ROLLBACK_SCRATCH="$SCRATCH_DIR"
    export ONEIMG_TARGET_VERSION="$version"
    create_quiesced_backup rollback
    export ONEIMG_PRE_ROLLBACK_BACKUP="$LAST_BACKUP_DIR"
    log "executing confirmed rollback hook; source backup remains at $directory"
    log "pre-rollback backup is retained at $LAST_BACKUP_DIR"
    ONEIMG_OPERATIONS_PHASE=apply bash -c "$ONEIMG_ROLLBACK_COMMAND"
    assert_backup_retained "$directory"
    assert_backup_retained "$LAST_BACKUP_DIR"
    log "rollback hook completed; backups were not removed; run monitor"
}

http_get() {
    local path="$1"
    local output="$2"
    shift 2
    command -v curl >/dev/null 2>&1 || return 1
    curl -fsS --connect-timeout "${ONEIMG_CURL_CONNECT_TIMEOUT:-5}" \
        --max-time "${ONEIMG_CURL_MAX_TIME:-15}" "$@" "$BASE_URL$path" -o "$output"
}

json_field() {
    python3 - "$1" "$2" <<'PY'
import json
import sys

try:
    with open(sys.argv[1], encoding="utf-8") as source:
        value = json.load(source)
    for part in sys.argv[2].split("."):
        value = value[part]
    if value is None:
        raise ValueError
except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError):
    sys.exit(1)
if isinstance(value, bool):
    print("true" if value else "false")
else:
    print(value)
PY
}

check_ready() {
    local body="$MONITOR_DIR/ready.json"
    local value=""
    http_get /ready "$body" || return 1
    value="$(json_field "$body" ready)" || return 1
    [[ "$value" == true ]]
}

check_version() {
    local body="$MONITOR_DIR/health.json"
    local status=""
    local version=""
    http_get /health "$body" || return 1
    status="$(json_field "$body" status)" || return 1
    version="$(json_field "$body" version)" || return 1
    [[ "$status" == ok && -n "$version" ]] || return 1
    if [[ -n "${ONEIMG_EXPECTED_VERSION:-}" && "$version" != "$ONEIMG_EXPECTED_VERSION" ]]; then
        log "version mismatch: expected $ONEIMG_EXPECTED_VERSION, got $version"
        return 1
    fi
    log "version: $version"
}

pid_command_matches() {
    local pid="$1"
    local expected="$2"
    local command_line=""
    if [[ -r "/proc/$pid/cmdline" ]]; then
        command_line="$(tr '\0' ' ' < "/proc/$pid/cmdline")" || return 1
    elif command -v ps >/dev/null 2>&1; then
        command_line="$(ps -p "$pid" -o args= 2>/dev/null)" || return 1
    else
        return 0
    fi
    [[ "$command_line" == *"$expected"* ]]
}

scheduler_process_running() {
    if [[ -n "${ONEIMG_SCHEDULER_PID:-}" ]]; then
        [[ "$ONEIMG_SCHEDULER_PID" =~ ^[1-9][0-9]*$ ]] || return 1
        kill -0 "$ONEIMG_SCHEDULER_PID" 2>/dev/null || return 1
        pid_command_matches "$ONEIMG_SCHEDULER_PID" oneimg-scheduler || return 1
        return 0
    fi
    command -v pgrep >/dev/null 2>&1 || return 1
    pgrep -f '[o]neimg-scheduler' >/dev/null 2>&1 || return 1
    return 0
}

scheduler_log_is_fresh() {
    local maximum_age="${ONEIMG_SCHEDULER_MAX_AGE_SECONDS:-180}"
    [[ "$maximum_age" =~ ^[1-9][0-9]*$ ]] || {
        log "ONEIMG_SCHEDULER_MAX_AGE_SECONDS must be a positive integer"
        return 1
    }
    [[ -r "$ONEIMG_SCHEDULER_LOG" ]] || return 1
    command -v python3 >/dev/null 2>&1 || return 1
    python3 - "$ONEIMG_SCHEDULER_LOG" "${ONEIMG_LOG_TAIL:-200}" "$maximum_age" <<'PY'
import datetime
import json
import re
import sys
import time
from collections import deque

path, tail_value, maximum_age_value = sys.argv[1:]
try:
    tail = int(tail_value)
    maximum_age = int(maximum_age_value)
    if tail <= 0 or maximum_age <= 0:
        raise ValueError
    with open(path, encoding="utf-8", errors="replace") as source:
        lines = deque(source, maxlen=tail)
except (OSError, ValueError):
    sys.exit(1)

timestamp_pattern = re.compile(
    r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}"
    r"(?:\.[0-9]+)?(?:Z|[+-][0-9]{2}:?[0-9]{2})"
)

def event_timestamp(line):
    try:
        payload = json.loads(line)
    except (json.JSONDecodeError, TypeError):
        payload = None
    value = None
    if isinstance(payload, dict):
        value = payload.get("timestamp") or payload.get("time")
        fields = payload.get("fields")
        if value is None and isinstance(fields, dict):
            value = fields.get("timestamp")
    if isinstance(value, (int, float)):
        return float(value)
    text = value if isinstance(value, str) else line
    if not isinstance(payload, dict) or not isinstance(value, str):
        match = timestamp_pattern.search(line)
        text = match.group(0) if match else ""
    if not text:
        return None
    try:
        parsed = datetime.datetime.fromisoformat(text.replace("Z", "+00:00"))
        if parsed.tzinfo is None:
            parsed = parsed.replace(tzinfo=datetime.timezone.utc)
        return parsed.timestamp()
    except (ValueError, OverflowError):
        return None

events = []
for line in lines:
    if "scheduler cleanup completed" not in line and "scheduler tick failed" not in line:
        continue
    events.append((event_timestamp(line), "scheduler tick failed" not in line))
if not events:
    sys.exit(1)
timestamp, succeeded = events[-1]
if not succeeded or timestamp is None:
    sys.exit(1)
age = time.time() - timestamp
if age < -60 or age > maximum_age:
    sys.exit(1)
PY
}

check_scheduler() {
    if [[ -n "${ONEIMG_SCHEDULER_CHECK:-}" ]]; then
        bash -c "$ONEIMG_SCHEDULER_CHECK" || return 1
        return 0
    fi
    [[ -n "${ONEIMG_SCHEDULER_LOG:-}" ]] || {
        log "scheduler monitoring requires ONEIMG_SCHEDULER_LOG or a check hook"
        return 1
    }
    scheduler_process_running || {
        log "scheduler process is not running"
        return 1
    }
    scheduler_log_is_fresh || {
        log "scheduler has no fresh successful tick"
        return 1
    }
    return 0
}

check_worker() {
    if [[ -n "${ONEIMG_WORKER_CHECK:-}" ]]; then
        bash -c "$ONEIMG_WORKER_CHECK"
        return
    fi
    if [[ -n "${ONEIMG_WORKER_LOG:-}" ]]; then
        [[ -r "$ONEIMG_WORKER_LOG" ]] || return 1
        if tail -n "${ONEIMG_LOG_TAIL:-200}" "$ONEIMG_WORKER_LOG" 2>/dev/null |
            grep -q 'worker tick failed'; then
            return 1
        fi
    fi
    if [[ -n "${ONEIMG_WORKER_PID:-}" ]]; then
        [[ "$ONEIMG_WORKER_PID" =~ ^[1-9][0-9]*$ ]] || return 1
        kill -0 "$ONEIMG_WORKER_PID" 2>/dev/null || return 1
        return 0
    fi
    command -v pgrep >/dev/null 2>&1 && pgrep -f '[o]neimg-core' >/dev/null 2>&1
}

check_queue() {
    local counts=""
    local queued=""
    local failed=""
    local database_path=""
    local client=""
    local authorization_file=""
    local maximum_failed="${ONEIMG_MAX_FAILED_JOBS:-0}"
    if [[ -n "${ONEIMG_QUEUE_CHECK:-}" ]]; then
        bash -c "$ONEIMG_QUEUE_CHECK"
        return
    fi
    if [[ -n "${ONEIMG_ADMIN_TOKEN:-}" ]]; then
        authorization_file="$MONITOR_DIR/admin-authorization.header"
        [[ "$ONEIMG_ADMIN_TOKEN" != *$'\r'* && "$ONEIMG_ADMIN_TOKEN" != *$'\n'* ]] || return 1
        printf 'Authorization: Bearer %s\n' "$ONEIMG_ADMIN_TOKEN" > "$authorization_file" || return 1
        chmod 600 "$authorization_file" || return 1
        http_get /internal/v1/admin/stats "$MONITOR_DIR/stats.json" \
            -H "@$authorization_file" || return 1
        rm -f "$authorization_file" || return 1
        queued="$(json_field "$MONITOR_DIR/stats.json" queued_jobs)" || return 1
        failed="$(json_field "$MONITOR_DIR/stats.json" failed_jobs)" || return 1
    elif [[ "$DATABASE_URL" == sqlite://* ]]; then
        database_path="$(sqlite_path_from_url "$DATABASE_URL")" || return 1
        counts="$(python3 - "$database_path" <<'PY'
import sqlite3
import sys
from pathlib import Path

path = Path(sys.argv[1]).resolve()
connection = sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)
try:
    rows = dict(connection.execute("SELECT status, COUNT(*) FROM jobs GROUP BY status"))
    print(f"{rows.get('queued', 0)}\t{rows.get('failed', 0)}")
finally:
    connection.close()
PY
        )" || return 1
        IFS=$'\t' read -r queued failed <<< "$counts"
    elif [[ "$DATABASE_URL" == mysql://* || "$DATABASE_URL" == mariadb://* ]]; then
        parse_mysql_url "$DATABASE_URL" || return 1
        client="${ONEIMG_MYSQL_CLIENT:-mysql}"
        command -v "$client" >/dev/null 2>&1 || return 1
        mysql_base_args || return 1
        counts="$(run_mysql "$client" --batch --skip-column-names \
            -e "SELECT (SELECT COUNT(*) FROM jobs WHERE status = 'queued'), (SELECT COUNT(*) FROM jobs WHERE status = 'failed')" \
            "$PARSED_NAME")" || return 1
        IFS=$'\t' read -r queued failed <<< "$counts"
    else
        return 1
    fi
    [[ "$queued" =~ ^[0-9]+$ && "$failed" =~ ^[0-9]+$ && "$maximum_failed" =~ ^[0-9]+$ ]] || return 1
    queued=$((10#$queued))
    failed=$((10#$failed))
    maximum_failed=$((10#$maximum_failed))
    if [[ -n "${ONEIMG_MAX_QUEUED_JOBS:-}" ]]; then
        [[ "$ONEIMG_MAX_QUEUED_JOBS" =~ ^[0-9]+$ ]] || return 1
        (( queued <= 10#$ONEIMG_MAX_QUEUED_JOBS )) || return 1
    fi
    (( failed <= maximum_failed )) || return 1
    log "queue: queued=$queued failed=$failed"
}

recover_backup() {
    local directory="$1"
    mkdir -p "$MONITOR_DIR/recovery/db" "$MONITOR_DIR/recovery/uploads" "$MONITOR_DIR/recovery/config" || return 1
    case "$BACKUP_KIND" in
        sqlite)
            copy_sqlite_online "$directory/$BACKUP_DB_FILE" "$MONITOR_DIR/recovery/db/oneimg.db" || return 1
            ;;
        mysql|mariadb)
            [[ -s "$directory/$BACKUP_DB_FILE" ]] || return 1
            ;;
    esac
    extract_archive "$directory/uploads.tar.gz" "$MONITOR_DIR/recovery/uploads" || return 1
    extract_archive "$directory/config.tar.gz" "$MONITOR_DIR/recovery/config" || return 1
}

check_backup() {
    local directory="$1"
    (
        verify_backup "$directory" || exit 1
        recover_backup "$directory" || exit 1
    ) >/dev/null 2>&1
}

find_latest_backup() {
    [[ -d "$BACKUP_ROOT" ]] || return 1
    find "$BACKUP_ROOT" -mindepth 1 -maxdepth 1 -type d -name 'backup-*' \
        -printf '%T@ %p\n' 2>/dev/null | sort -nr |
        awk 'NR == 1 {sub(/^[^ ]* /, ""); print}'
}

run_check() {
    local name="$1"
    shift
    local status=0
    set +e
    ( set -e; "$@" )
    status=$?
    set -e
    if [[ "$status" -eq 0 ]]; then
        printf 'PASS %s\n' "$name"
    else
        printf 'FAIL %s\n' "$name" >&2
        MONITOR_FAILURES=$((MONITOR_FAILURES + 1))
    fi
}

cmd_monitor() {
    local directory="${1:-}"
    [[ $# -le 1 ]] || { usage; return 2; }
    MONITOR_DIR="$(mktemp -d "${TMPDIR:-/tmp}/oneimg-monitor-XXXXXX")"
    if [[ -z "$directory" ]]; then
        directory="$(find_latest_backup)" || true
    fi
    run_check readiness check_ready
    run_check version check_version
    run_check scheduler check_scheduler
    run_check worker check_worker
    run_check queue check_queue
    if [[ -n "$directory" ]]; then
        run_check "backup recoverability ($directory)" check_backup "$directory"
    else
        printf 'FAIL backup recoverability (no backup found)\n' >&2
        MONITOR_FAILURES=$((MONITOR_FAILURES + 1))
    fi
    if (( MONITOR_FAILURES > 0 )); then
        log "$MONITOR_FAILURES monitor check(s) failed"
        return 1
    fi
    log "all monitor checks passed"
}

main() {
    local command="${1:-}"
    if [[ $# -gt 0 ]]; then
        shift
    fi
    case "$command" in
        backup) cmd_backup "$@" ;;
        restore) cmd_restore "$@" ;;
        upgrade) cmd_upgrade "$@" ;;
        rollback) cmd_rollback "$@" ;;
        monitor) cmd_monitor "$@" ;;
        ''|-h|--help|help) usage ;;
        *) usage; return 2 ;;
    esac
}

main "$@"
