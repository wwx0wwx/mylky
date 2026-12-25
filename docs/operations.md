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

## 启动与健康检查

```bash
docker compose -f deploy/docker-compose.v2.yml up -d --build
curl -fsS http://127.0.0.1:18090/health
curl -fsS http://127.0.0.1:18090/ready
scripts/cutover-v2.sh
```

`/health` 检查进程，`/ready` 检查数据库连接。Scheduler 日志应包含
`scheduler cleanup completed`。

## 备份

### SQLite

```bash
sqlite3 /data/oneimg.db ".backup '/backup/oneimg-$(date +%F).db'"
```

### MySQL/MariaDB

```bash
mariadb-dump -h mysql -u oneimg -p oneimg \
  > "/backup/oneimg-$(date +%F).sql"
```

### 文件与配置

```bash
tar -C /data -czf "/backup/uploads-$(date +%F).tar.gz" uploads
tar -C /etc/oneimg -czf "/backup/oneimg-config-$(date +%F).tar.gz" .
```

对象存储环境需要同时启用 Bucket 版本控制或独立备份。Redis 只承载队列
通知，不要求单独备份；数据库任务表包含任务状态和 payload。

## 恢复

1. 停止 `core` 和 `scheduler`。
2. 恢复数据库备份到 `ONEIMG_DATABASE_URL`。
3. 恢复本地 `uploads` 目录，或恢复对象存储 Bucket。
4. 恢复 `/etc/oneimg/oneimg.env`。
5. 启动 `core` 和 `scheduler`。
6. 执行健康检查和 `scripts/smoke.sh`。

## 升级

```bash
git fetch --tags
git checkout vX.Y.Z
docker compose -f deploy/docker-compose.v2.yml up -d --build
scripts/cutover-v2.sh
```

Rust 启动时自动执行对应数据库迁移。升级前必须完成数据库和文件备份。

## 回滚

```bash
git checkout vPREVIOUS
docker compose -f deploy/docker-compose.v2.yml up -d --build
```

如果新版本已经执行不兼容迁移，先恢复升级前数据库备份，再启动旧版本。
图片文件 Key 和公开 URL 不随版本变化，不需要重写。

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
