# OneimgPro 运维手册

## 运行拓扑

第二版生产拓扑由以下进程组成：

1. `oneimg-core`：Rust HTTP API、上传、存储和 Worker。
2. `oneimg-scheduler`：清理过期分享、验证码和终态任务。
3. Redis：可选的任务 Stream 发布端；数据库任务表始终是可靠状态源。
4. Vue Admin：`apps/admin` 构建后的静态 SPA。
5. Nuxt Public：`apps/public` 的 SSR 进程。
6. Nginx：统一 `/api`、`/internal`、`/uploads`、`/admin` 和公开站入口。

## 必需配置

```bash
ONEIMG_BIND_ADDR=0.0.0.0:18090
ONEIMG_DATABASE_URL=sqlite:///data/oneimg.db
ONEIMG_UPLOAD_DIR=/data/uploads
ONEIMG_PUBLIC_BASE_URL=https://img.example.com
ONEIMG_CORS_ORIGINS=https://img.example.com
ONEIMG_TRUSTED_PROXIES=127.0.0.1,::1
ONEIMG_RATE_LIMIT_PER_MINUTE=600
ONEIMG_LICENSE_MODE=local
ONEIMG_REDIS_URL=redis://redis:6379/0
```

`ONEIMG_CORS_ORIGINS` is a comma-separated list of exact browser origins. When
the public site and API share one Nginx origin, list that origin; when using
the exposed Compose ports directly, list the public site origin such as
`http://localhost:3000`. The admin image proxies `/api`, `/internal`, and
`/uploads` to `ONEIMG_CORE_URL` (default `http://core:18090`).

Nuxt SSR uses `NUXT_SERVER_API_BASE` (for example `http://core:18090`) while
browsers use `NUXT_PUBLIC_API_BASE` (for example `http://localhost:18090`).
Keep these separate when the public site runs in a container network.

`ONEIMG_RATE_LIMIT_PER_MINUTE` controls the per-client fixed-window limit for
`/api/*` and `/internal/*`; `0` disables it. Responses include
`X-RateLimit-Limit`, `X-RateLimit-Remaining`, and `X-RateLimit-Reset` headers,
and over-limit requests return `429` with `Retry-After`.

The v2 Compose stack waits for Redis's health check before starting core.
If Redis is unavailable outside Compose, core continues with database polling.

MySQL/MariaDB 使用：

```bash
ONEIMG_DATABASE_URL='mysql://oneimg:password@mysql:3306/oneimg'
```

Oracle MySQL 8 可以叠加 `deploy/docker-compose.mysql.yml`，无需修改基础
Compose 文件：

```bash
export ONEIMG_MYSQL_PASSWORD='replace-me'
export ONEIMG_MYSQL_ROOT_PASSWORD='replace-me-too'
docker compose -f deploy/docker-compose.v2.yml -f deploy/docker-compose.mysql.yml up -d --build
```

该 override 默认使用 `mysql:8.4`，可通过 `ONEIMG_MYSQL_IMAGE` 切换到 8.0，
MySQL 端口只绑定 `127.0.0.1`。生产环境必须替换密码、配置独立备份，并确认
`ONEIMG_TRUSTED_PROXIES` 只包含真实反向代理地址；未信任的客户端转发头不会
用于限流标识。
基础 Compose 的宿主机 core 端口可通过 `ONEIMG_CORE_PORT` 覆盖，适合测试站或
同机多实例共存。

core 和 scheduler 共用带重试的迁移入口；两者同时启动时，短暂的重复列、锁竞争
会自动重试，不会因迁移竞争直接退出。`tests/ops/migration-race.sh` 覆盖全新安装，
设置 `ONEIMG_MIGRATION_BASE_DB` 后也可验证旧版数据库升级。

## 启动与健康检查

```bash
docker compose -f deploy/docker-compose.v2.yml up -d --build
curl -fsS http://127.0.0.1:18090/health
curl -fsS http://127.0.0.1:18090/ready
scripts/cutover-v2.sh
```

`/health` 检查进程，`/ready` 检查数据库连接。Scheduler 日志应包含
`scheduler cleanup completed`。

公开相册解锁使用 `POST /api/v2/explore/albums/{id}/unlock` 或
`POST /api/v2/explore/photos/{id}/unlock`；`/api/v2/albums/{id}/unlock` 和
`/api/v2/photos/{id}/unlock` 是相同处理器的别名。密码只放在 JSON 请求体中，
响应中的 `grant.token` 是短期、64 个十六进制字符的凭据。Nuxt 只把它保存在
浏览器内存中，通过 `X-Album-Grant` 请求受保护接口；受保护图片使用带该请求头
的 `fetch` 转成 Blob 和临时 object URL，并在替换或卸载时释放。解锁、页面和图片
请求使用 `no-referrer`，不会把密码或 grant 放入图片 URL、query 或 history。
Nuxt 中间件会将相册/图片页面上遗留的 `password`/`grant` query 从当前历史记录项
中替换掉；首次请求仍应避免携带凭据，入口访问日志也必须按敏感信息保护。

## 自动化运维入口

`scripts/operations.sh` 提供 `backup`、`restore`、`upgrade`、`rollback` 和
`monitor`。脚本在仓库根目录运行，建议所有路径使用绝对路径。需要 Bash、
Python 3、`tar`、`sha256sum` 和 `curl`；MySQL 还需要相应的 dump/client 工具。
备份目录使用 `umask 077`，其中包含数据库凭据和用户数据，必须独立保护。
备份创建会检查 SQLite 数据库、uploads 和 config，拒绝符号链接、硬链接和特殊文件；
恢复前也会重新检查备份目录和归档成员，保持创建与恢复的安全规则一致。

```bash
export ONEIMG_DATABASE_URL='sqlite:///data/oneimg.db'
export ONEIMG_UPLOAD_DIR=/data/uploads
export ONEIMG_CONFIG_DIR=/etc/oneimg
export ONEIMG_BACKUP_DIR=/var/backups/oneimg
```

可以用 `ONEIMG_CONFIG_FILE=/etc/oneimg/oneimg.env` 代替配置目录。`backup`
会同时保存数据库、uploads 和配置，并生成 `SHA256SUMS`；缺少任一输入时失败，
不会静默生成不完整备份。SQLite 使用在线 backup API，不会直接复制正在写入的
数据库文件。单独执行 `backup` 仍是在线备份，数据库与 uploads/config 不是跨资源
原子快照；需要一致性备份时，必须先按部署方式停写，或使用下面的 live 操作 hooks。

```bash
scripts/operations.sh backup
```

`restore --cutover`、`upgrade` 和 `rollback` 必须额外提供两个可信的部署 hook：

```bash
export ONEIMG_QUIESCE_COMMAND=/usr/local/sbin/oneimg-quiesce
export ONEIMG_WRITERS_STOPPED_COMMAND=/usr/local/sbin/oneimg-writers-stopped
```

`ONEIMG_PRE_BACKUP_COMMAND` 可作为 `ONEIMG_QUIESCE_COMMAND` 的别名，但两者不能
同时设置。quiesce hook 必须停止 `core`、`scheduler` 及所有其他数据库、 uploads
和对象存储写入方，阻止 supervisor 自动重启，并等待进程真正退出。writers-stopped
hook 必须独立检查这些写入方，全部停止时才返回 0；不要在生产环境用 `true` 代替
检查。脚本按以下顺序执行，原有的 cutover/upgrade/rollback 部署 hook 接口不变：

`quiesce → pre-backup 检查 → 数据库+uploads+config 快照 → post-backup 检查 → 部署 hook`

hook 可通过 `ONEIMG_OPERATIONS_ACTION`（`cutover`、`upgrade` 或 `rollback`）和
`ONEIMG_OPERATIONS_PHASE`（`quiesce`、`pre-backup`、`post-backup`、`apply`）识别
阶段；快照后的检查还会收到 `ONEIMG_OPERATIONS_BACKUP`。任一停写检查失败都不会
执行部署 hook；快照后检查失败会删除刚创建的可疑备份。脚本不能替代部署拓扑知识，
也不能在 hook 失败后自动重启服务，失败时必须按部署文档执行恢复。

Oracle MySQL 使用 `mysqldump --single-transaction`（并带 `--quick`、
`--triggers` 和 `--hex-blob`）；MariaDB 默认使用 `mariadb-dump`，同样启用
`--single-transaction`。可通过 `ONEIMG_MYSQLDUMP`、`ONEIMG_MARIADB_DUMP` 和
`ONEIMG_MYSQL_CLIENT` 指定二进制路径。生产环境优先设置
`ONEIMG_MYSQL_DEFAULTS_FILE`；否则密码通过 `MYSQL_PWD` 环境变量传给客户端。
数据库 URL 通过环境变量传给解析器，密码不会放入 Python、mysql/mysqldump 或
curl 的进程参数，URL 凭据也不会写入 `backup-meta.env` 或 manifest。

备份目录包含 `database.sqlite3` 或 `database.sql`、`uploads.tar.gz`、
`config.tar.gz`、`upload-files.json`、`backup-meta.env` 和 `SHA256SUMS`。
`upload-files.json` 从数据库逐条列出原图和缩略图的路径、大小及 SHA256；创建备份时
缺少文件、路径不安全或原图大小不符会直接失败。恢复时还会从恢复库重新读取照片和
回收站记录，逐一核对归档中的文件与内容，旧备份没有该清单时仍会核对实际文件。
对象存储不会被本地
uploads 归档覆盖，必须同时启用 Bucket 版本控制或独立备份。Redis 只承载队列
通知，不要求单独备份；数据库任务表包含任务状态和 payload。

## 恢复

默认恢复只写入 scratch，不清除或替换线上数据：

```bash
scripts/operations.sh restore /var/backups/oneimg/backup-YYYYMMDDTHHMMSSZ-XXXXXX
```

命令先验证 manifest 和归档，再把数据库恢复到 scratch、解包 uploads/config，
并按恢复后的数据库核对每张照片、缩略图的大小和内容哈希，再输出
`SCRATCH_DIR=...`。SQLite 会执行完整性检查。scratch 含敏感数据，默认
保留供检查；设置 `ONEIMG_KEEP_SCRATCH=0` 可在命令退出时清理本地 scratch。
MySQL/MariaDB 还会删除显式校验且与线上库不同的 scratch database；该数据库
清理失败会让命令返回非零，不会静默当作成功。

MySQL/MariaDB 恢复必须额外指定一个**已存在且为空、且与线上库不同的**
`ONEIMG_SCRATCH_DATABASE_URL`。脚本只向该 scratch 库导入并检查表，绝不会把
scratch 导入当作线上恢复：

```bash
ONEIMG_SCRATCH_DATABASE_URL='mysql://oneimg:password@mysql:3306/oneimg_restore_scratch' \
  scripts/operations.sh restore /var/backups/oneimg/backup-XXXXXX
```

真正的 cutover 必须同时提供可信的 quiesce、writers-stopped、部署 hook 和精确
确认值。quiesce hook 负责停止 `core`/`scheduler` 及其他写入方；部署 hook 在已
停写且备份完成后，把 scratch 中的数据库/uploads/config 安装到实际部署、启动
服务并执行健康检查；脚本不猜测 Compose、systemd 或 volume 的布局。

```bash
ONEIMG_CUTOVER_COMMAND=/usr/local/sbin/oneimg-restore-cutover \
ONEIMG_QUIESCE_COMMAND=/usr/local/sbin/oneimg-quiesce \
ONEIMG_WRITERS_STOPPED_COMMAND=/usr/local/sbin/oneimg-writers-stopped \
ONEIMG_CONFIRM_CUTOVER=/var/backups/oneimg/backup-XXXXXX \
  scripts/operations.sh restore /var/backups/oneimg/backup-XXXXXX --cutover
```

确认值必须与传入的备份路径完全一致。执行 hook 前会再创建一个 pre-cutover
备份，并通过 `ONEIMG_RESTORE_SCRATCH`、`ONEIMG_RESTORE_BACKUP` 和
`ONEIMG_PRE_CUTOVER_BACKUP` 传给 hook。缺少 hook 或确认时不会执行 cutover。
完成后运行 `monitor` 和 `scripts/smoke.sh`。hook 返回后会重新验证相关备份，
删除或损坏备份会使命令以非零状态退出。

## 升级

升级同样需要显式确认、quiesce/writers-stopped 检查和部署 hook。脚本先停写并
验证、再创建备份，最后传入 `ONEIMG_TARGET_VERSION` 和
`ONEIMG_PRE_UPGRADE_BACKUP`：

```bash
ONEIMG_UPGRADE_COMMAND=/usr/local/sbin/oneimg-upgrade \
ONEIMG_QUIESCE_COMMAND=/usr/local/sbin/oneimg-quiesce \
ONEIMG_WRITERS_STOPPED_COMMAND=/usr/local/sbin/oneimg-writers-stopped \
ONEIMG_CONFIRM_UPGRADE=vX.Y.Z \
  scripts/operations.sh upgrade vX.Y.Z
```

部署 hook 必须负责 release/源码选择、构建、部署、迁移、重新启动服务并保留备份。脚本不执行
`git fetch`、`git checkout` 或其他 git 变更。Rust 启动时会自动执行对应数据库
迁移，因此升级前备份和升级后的 `monitor` 都是必需步骤。

## 回滚

```bash
ONEIMG_ROLLBACK_COMMAND=/usr/local/sbin/oneimg-rollback \
ONEIMG_QUIESCE_COMMAND=/usr/local/sbin/oneimg-quiesce \
ONEIMG_WRITERS_STOPPED_COMMAND=/usr/local/sbin/oneimg-writers-stopped \
ONEIMG_CONFIRM_ROLLBACK=vPREVIOUS \
  scripts/operations.sh rollback /var/backups/oneimg/backup-XXXXXX vPREVIOUS
```

rollback 会先验证并 scratch-restore 指定的备份，确认后停写、验证并创建新的
pre-rollback 备份，再把 `ONEIMG_ROLLBACK_BACKUP`、`ONEIMG_ROLLBACK_SCRATCH`、
`ONEIMG_PRE_ROLLBACK_BACKUP` 和 `ONEIMG_TARGET_VERSION` 传给 hook。源备份和
新备份都不会被脚本删除或覆盖。hook 必须处理不兼容迁移时的数据库恢复和旧版本
部署及服务重启；图片文件 Key 和公开 URL 不随版本变化，不需要重写。hook 返回后
同样会重新验证源备份和 pre-rollback 备份。

## 监控

```bash
ONEIMG_BASE_URL=http://127.0.0.1:18090 \
ONEIMG_EXPECTED_VERSION=2.7.6 \
ONEIMG_ADMIN_TOKEN="$ONEIMG_ADMIN_TOKEN" \
ONEIMG_SCHEDULER_CHECK='/usr/local/sbin/oneimg-scheduler-check' \
ONEIMG_WORKER_CHECK='/usr/local/sbin/oneimg-worker-check' \
  scripts/operations.sh monitor /var/backups/oneimg/backup-XXXXXX
```

不传备份路径时检查 `ONEIMG_BACKUP_DIR` 下最新的 `backup-*` 目录。监控项为：

- `readiness`：`/ready` 返回成功且 `ready=true`。
- `version`：`/health` 返回 `status=ok`、非空 version，并匹配可选的
  `ONEIMG_EXPECTED_VERSION`。
- `scheduler` 和 `worker`：优先执行上述 check hook；也支持
  `ONEIMG_SCHEDULER_PID`/`ONEIMG_WORKER_PID` 或本机 `pgrep`。未提供 scheduler
  hook 时，必须同时有存活进程和可读的 `ONEIMG_SCHEDULER_LOG`，最新事件必须是
  未过期的 `scheduler cleanup completed`；默认最大年龄为 180 秒，可通过
  `ONEIMG_SCHEDULER_MAX_AGE_SECONDS` 调整。显式 scheduler PID 还会在系统提供
  进程命令行时核对 `oneimg-scheduler`，避免 PID 重用误报。`ONEIMG_WORKER_LOG`
  只检查近期错误，仍需 PID、hook 或 `pgrep` 证明进程存在。当前没有独立的
  scheduler/worker HTTP health endpoint，远程监控必须提供 hook；进程存在不等于
  worker 正在处理任务。
- `queue`：使用 `ONEIMG_ADMIN_TOKEN` 查询 `/internal/v1/admin/stats`，或在同
  一实例上直接只读查询 SQLite/MySQL 的 `jobs` 表。默认 failed 数必须为 0，可
  用 `ONEIMG_MAX_FAILED_JOBS` 和 `ONEIMG_MAX_QUEUED_JOBS` 设置阈值；也可用
  `ONEIMG_QUEUE_CHECK` 接入现有队列探针。admin token 通过 mode-600 临时 header
  文件交给 curl，不会出现在 curl 进程参数中。
- `backup recoverability`：验证 SHA256 manifest、读取并解包两个归档，并对
  SQLite 做一次 scratch restore + integrity check。MySQL 监控只做 manifest、
  非空 dump 和归档检查；完整可恢复性仍需定期执行上面的 scratch MySQL restore。

任一检查失败都会返回非零状态。每个检查在独立的 `errexit` 子 shell 中运行并
显式保存退出状态；备份 manifest、解包或 SQLite restore 失败都会计入失败，不会
被 `if`/`errexit` 掩盖。监控不会执行 cutover、升级或回滚。

## 运维测试

```bash
tests/ops/operations.sh
tests/ops/mysql-compose.sh
```

测试使用临时 SQLite 数据库、stubbed MySQL/HTTP 命令和临时 scheduler 进程/日志，
覆盖链接拒绝、scratch 清理及清理失败、凭据进程参数、monitor 失败传播和
scheduler 新鲜度/进程检查，不连接生产服务。`mysql-compose.sh` 会启动独立的
Oracle MySQL 8 Compose 栈，验证迁移、健康版本、非法上传无残留、相册授权、
真实 dump/scratch restore 和 monitor，也覆盖同秒回收站分页、遗留自动删除任务
补跑及调度器先启动时的保留、MySQL 孤儿清理与到期并发争用，结束后删除测试
容器、卷和临时目录；它
需要 Docker、curl、jq、Python 3 和 MySQL 客户端，不会连接生产服务。

## LTS 验收边界

v2.7.6 是稳定性加固版本，不表示仅凭单元测试就完成长期稳定性证明。发布前应
保留本次 Rust、前端、安全、Ops 和 Oracle MySQL 8 实机测试结果；在目标生产
拓扑上还必须完成连续 7～14 天 soak、压力、故障注入、备份恢复演练和升级回滚
验收。若这些项目尚未完成，应将发布说明中的 LTS 标记为候选，不得把“长期稳定”
当作已经验证的结论。

## 队列与失败任务

- 数据库 `jobs` 表是任务状态源。
- Redis Stream 名称为 `lsky:queue:jobs`。
- Worker 失败任务保留 `failed` 状态，可通过后台 retry 接口重新排队。
- 未配置 Redis 时 Worker 继续轮询数据库，不影响功能。

## 日志

核心和 Scheduler 输出 JSON 日志，包含时间、level、target、message 和请求
追踪字段。建议由容器日志或 systemd journal 统一采集。

## 回滚开关

第一版 PHP UI Shell 仍保留在 `apps/php-ui`。切换期间通过 Nginx 路由决定
`/admin` 指向 PHP 或 Vue；Rust API 始终保留 `/api/v2` 兼容入口。
