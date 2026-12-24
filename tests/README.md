# OneimgPro 测试

## 契约与集成

```bash
ONEIMG_BASE=http://127.0.0.1:18090 tests/integration/api-smoke.sh
```

设置 `ONEIMG_PHP_BASE` 可同时比较 PHP 与 Rust 的公开响应状态。

## 安全

```bash
ONEIMG_BASE=http://127.0.0.1:18090 tests/security/csrf.sh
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
