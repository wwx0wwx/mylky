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

## 生产反向代理

```bash
tests/deploy/admin-proxy.sh
```

The test requires `nginx`, `envsubst`, `curl`, `jq`, and `python3`. It renders
`apps/admin/nginx/default.conf.template` and verifies `/api`, `/internal`,
`/uploads`, forwarded headers, and SPA fallback through a real Nginx process.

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
