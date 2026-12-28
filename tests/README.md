# OneimgPro 测试

## 契约与集成

```bash
ONEIMG_BASE=http://127.0.0.1:18090 tests/integration/api-smoke.sh
```

设置 `ONEIMG_PHP_BASE` 可同时比较 PHP 与 Rust 的公开响应状态。

## 安全

```bash
ONEIMG_BASE=http://127.0.0.1:18090 tests/security/csrf.sh
ONEIMG_BASE=http://127.0.0.1:18090 \
ONEIMG_CORS_ORIGIN=http://127.0.0.1:3000 \
tests/security/cors.sh
ONEIMG_BASE=http://127.0.0.1:18090 tests/security/album-password.sh
ONEIMG_BASE=http://127.0.0.1:18090 tests/integration/upload-size.sh
ONEIMG_BASE=http://127.0.0.1:18090 tests/integration/public-ssr-base.sh
ONEIMG_BASE=http://127.0.0.1:18090 tests/security/rate-limit.sh
```

`cors.sh` requires the running core to allow `ONEIMG_CORS_ORIGIN`.
`album-password.sh` verifies that protected album photos do not leak through
explore, public user lists, photo detail, file, thumbnail, or `/uploads/*`.
`upload-size.sh` verifies that a 2 MB image upload reaches the handler and is
stored with the expected size, and that non-image uploads are rejected.
`public-ssr-base.sh` verifies that Nuxt SSR can use an internal API address
while browsers receive a separate public API address.
`rate-limit.sh` verifies the per-client API limit, 429 response, and rate-limit
headers. Set `ONEIMG_RATE_LIMIT_LIMIT` to match a non-default server limit.
The HTTP rate-limit test sends `X-Forwarded-For`; run the core with
`ONEIMG_TRUSTED_PROXIES=127.0.0.1,::1` (or the actual proxy addresses) so the
test exercises the trusted-proxy path. Direct untrusted clients are covered by
the Rust forwarding-header regression tests.

## 生产反向代理

```bash
tests/deploy/admin-proxy.sh
```

The test requires `nginx`, `envsubst`, `curl`, `jq`, and `python3`. It renders
`apps/admin/nginx/default.conf.template` and verifies `/api`, `/internal`,
`/uploads`, forwarded headers, and SPA fallback through a real Nginx process.

## 运维与 MySQL 实机验证

```bash
tests/ops/operations.sh
tests/ops/mysql-compose.sh
tests/ops/stability-flow.sh
tests/ops/migration-race.sh
```

`operations.sh` 使用临时目录和 stub 命令验证备份、恢复、升级、回滚及监控，
包括备份前缺原图、恢复归档缺原图和逐文件内容校验。
`mysql-compose.sh` 启动独立的 Oracle MySQL 8 Compose 栈，验证迁移、上传、相册
授权、备份恢复和监控，并在退出时清理测试资源。
`stability-flow.sh` 启动隔离核心，验证未来定时删除不阻塞 ZIP 导出、过期 lease
重启恢复、站点配置持久化和健康版本一致性。
`migration-race.sh` 同时启动 core 和 scheduler，验证并发迁移不会因重复列或锁竞争失败；
设置 `ONEIMG_MIGRATION_BASE_DB` 可额外用旧版数据库验证升级。

## 前端授信回归

```bash
/opt/node22/bin/npm --prefix apps/public test
```

## 性能冒烟

```bash
ONEIMG_BASE=http://127.0.0.1:18090 \
ONEIMG_REQUESTS=200 ONEIMG_CONCURRENCY=10 \
tests/performance/load.sh
```

## 浏览器 E2E

启动核心、Vue Admin 和 Nuxt Public 后：

```bash
cd tests/e2e
pnpm install
pnpm exec playwright install chromium
ONEIMG_PUBLIC_URL=http://127.0.0.1:3000 \
ONEIMG_ADMIN_URL=http://127.0.0.1:5173 \
pnpm test
```
