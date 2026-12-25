# OneimgPro 验收报告

验收基线：`docs/rust-rewrite-plan.md`。

## 阶段验收

| 阶段 | 结果 | 交付物与证据 |
|---|---|---|
| 0 契约冻结 | 通过 | `contracts/routes.csv`、`contracts/openapi.yaml`、`contracts/openapi.json`、`contracts/fixtures/`、`scripts/contract-test.sh` |
| 1 基础层与认证 | 通过 | Axum/SQLx Any、安装、注册、登录、Token、OAuth、本地授权、CSRF、`license::tests` |
| 2 媒体核心 | 通过 | 上传、缩略图、处理、删除、相册密码、标签、分享、探索、私有链接、本地/S3/MinIO |
| 3 计费 | 通过 | 套餐、优惠券、订单预览、订单、模拟支付、回调幂等、退款、容量 |
| 4 内容与社区 | 通过 | 公告、页面、反馈、工单、举报、点赞、通知 |
| 5 AI 与异步 | 通过 | AI 任务、扫描、ZIP 导出、主题、升级、Redis Streams、独立 Scheduler |
| 6 第一版切换 | 通过 | Rust Core、PHP UI Shell、`deploy/docker-compose.yml`、切换脚本 |
| 7 Vue 管理后台 | 通过 | `apps/admin`、资源列表、删除操作、上传、登录、类型检查和生产构建 |
| 8 Nuxt 公开站 | 通过 | `apps/public`、首页、登录、注册、上传、探索、相册、图片详情、分享、SSR 构建 |
| 9 无 PHP 切换 | 通过 | `deploy/docker-compose.v2.yml`、`scripts/cutover-v2.sh`、Vue/Nuxt 生产镜像 |

## 关键实机验证

- SQLite：注册、上传、相册、分享、Worker。
- MariaDB 10.11：迁移、注册、上传、设置 upsert、分享、Worker。
- MinIO/S3：上传、对象列表、公开 `/uploads/*` 下载、字节一致性。
- Redis 7：`lsky:queue:jobs` Stream 写入，Worker 任务完成。
- Scheduler：过期分享清理。
- CSRF：无头 403、正确头 200。
- 相册密码：缺失/错误 400、正确/清除 200。
- 旧版 V1/V2 兼容：策略、Token、上传、图片、相册、分享互动、AI、订单、工单。

## 最终门禁

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
node scripts/generate-openapi.mjs
git diff --exit-code -- contracts/openapi.yaml contracts/openapi.json
pnpm --dir apps/admin typecheck
pnpm --dir apps/admin build
pnpm --dir apps/public typecheck
pnpm --dir apps/public build
pnpm --dir tests/e2e exec tsc --noEmit
```

## 发布记录

功能切片从 `v0.119.0` 到 `v0.140.0` 均已单独提交、打 tag 并创建 GitHub
Release。最终第二版汇总版本为 `v2.4.0`，后续部署修复版本为 `v2.4.1`。每个版本的
变化和验证说明见 `CHANGELOG.md` 与 GitHub Releases。

## 兼容标识

`/api/v2`、`/api/v1`、`/api/v3`、`lsky` 前缀、旧存储 Key、旧数据库键和旧
图片 URL 继续保留；用户可见品牌统一为 `OneimgPro`。
