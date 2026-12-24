# OneimgPro 功能矩阵

本矩阵对应 `docs/rust-rewrite-plan.md` 的阶段 0 交付物。所有业务写入均由 Rust Core 负责；PHP 仅保留 UI Shell 和只读查询。

## 核心模块

| 模块 | Rust 路由 | 写入方 | 第一版 UI | 第二版 UI | 验收证据 |
|---|---|---|---|---|---|
| 安装与授权 | `/api/v2/install`、`/api/v2/license`、`/api/v2/license/status` | Rust | PHP 安装页 | Vue 登录/安装 | `cargo test`、离线授权单测 |
| 注册与登录 | `/api/v2/auth/*`、`/api/v2/oauth/*` | Rust | PHP 登录页 | Vue 登录页 | 认证端到端脚本 |
| 用户与 Token | `/api/v2/user/me`、`/api/v2/user/tokens*` | Rust | PHP 账户页 | Vue 用户页 | 用户资源端到端脚本 |
| 图片 | `/api/v2/user/photos*`、`/api/v2/upload` | Rust | PHP 图片页 | Vue 图片页 | 上传、缩略图、私有链接测试 |
| 相册 | `/api/v2/user/albums*`、`/api/v2/albums*` | Rust | PHP 相册页 | Vue 相册页 | 相册密码与批量操作测试 |
| 标签 | `/api/v2/tags`、`/api/v2/photos/{id}/tags` | Rust | PHP 标签页 | Vue 标签页 | 标签挂载/移除测试 |
| 分享 | `/api/v2/user/shares*`、`/api/v2/shares*` | Rust | PHP 分享页 | Nuxt 分享页 | 分享链接与举报/点赞测试 |
| 探索 | `/api/v2/explore/*` | Rust | 现有公开主题 | Nuxt 探索页 | 用户名解析与互动测试 |
| 套餐与订单 | `/api/v2/plans*`、`/api/v2/user/orders*` | Rust | PHP 订单页 | Vue 订单页 | 优惠券预览、取消、删除测试 |
| 支付 | `/api/v2/payment/callback*` | Rust | PHP 订单页 | Vue 订单页 | 模拟回调与幂等测试 |
| 用户组与容量 | `/api/v2/user/groups*`、`/api/v2/user/capacities*` | Rust | PHP 用户组页 | Vue 用户组页 | 组/容量生命周期测试 |
| 公告与页面 | `/api/v2/notices*`、`/api/v2/pages*` | Rust | PHP 内容页 | Nuxt 内容页 | 公开读取测试 |
| 反馈与工单 | `/api/v2/user/feedback`、`/api/v2/user/tickets*` | Rust | PHP 工单页 | Vue 工单页 | 工单回复、关闭、删除测试 |
| 举报与通知 | `/api/v2/user/reports`、`/api/v2/user/notifications*` | Rust | PHP 内容页 | Vue 通知页 | 举报与通知测试 |
| AI 任务 | `/api/v2/user/ai/*` | Rust Worker | PHP AI 页 | Vue AI 页 | Mock Provider 任务完成测试 |
| 扫描任务 | `/api/v2/user/scan-tasks*` | Rust Worker | PHP 扫描页 | Vue 扫描页 | 扫描任务测试 |
| 图片导出 | `/api/v2/user/exports*` | Rust Worker | PHP 导出页 | Vue 导出页 | ZIP 导出与下载测试 |
| 主题 | `/api/v2/themes*`、`/internal/v1/admin/themes*` | Rust | PHP 主题页 | Nuxt 主题导入器 | 主题导入/导出测试 |
| 升级 | `/internal/v1/admin/upgrade/*` | Rust Worker | PHP 升级页 | Vue 系统页 | 本地授权固定版本测试 |
| 存储驱动 | `/internal/v1/admin/storage-drivers*` | Rust | PHP 存储页 | Vue 存储页 | 本地存储与 S3 配置测试 |
| AI 驱动 | `/internal/v1/admin/ai-drivers*` | Rust | PHP AI 驱动页 | Vue AI 驱动页 | 驱动 CRUD 测试 |
| 支付驱动 | `/internal/v1/admin/payment-drivers*` | Rust | PHP 支付驱动页 | Vue 支付驱动页 | 驱动 CRUD 与模拟回调测试 |
| 邮件/短信驱动 | `/internal/v1/admin/mail-drivers*`、`/internal/v1/admin/sms-drivers*` | Rust | PHP 驱动页 | Vue 驱动页 | 捕获服务测试 |
| 扫描驱动 | `/internal/v1/admin/scan-drivers*` | Rust | PHP 扫描驱动页 | Vue 扫描驱动页 | 驱动 CRUD 测试 |

## 阶段门禁

| 阶段 | 交付物 | 当前证据 |
|---|---|---|
| 0 | 路由矩阵、OpenAPI、fixtures、双跑脚本 | `contracts/routes.csv`、`contracts/openapi.yaml`、`contracts/fixtures/`、`scripts/contract-test.sh` |
| 1 | Rust 基础层、认证、设置、安装、本地授权 | `crates/core/src/*`、`license::tests` |
| 2 | 图片、相册、标签、分享、探索、存储 | `crates/core/src/api.rs`、`crates/core/src/storage.rs` |
| 3 | 套餐、订单、优惠券、支付回调 | `crates/core/src/api.rs`、`crates/core/src/worker.rs` |
| 4 | 内容、社区、工单、通知 | `crates/core/src/api.rs` |
| 5 | AI、扫描、导出、主题、升级 | `crates/core/src/worker.rs` |
| 6 | PHP UI Shell 与 Rust 业务写入 | `apps/php-ui/index.php`、`deploy/docker-compose.yml` |
| 7 | Vue 管理后台 | `apps/admin` |
| 8 | Nuxt 公开站 | `apps/public` |
| 9 | 无 PHP 部署与品牌切换 | `deploy/docker-compose.v2.yml`、`scripts/cutover-v2.sh` |

## 兼容标识

以下标识永久保留，不随品牌切换改名：

- `/api/v2/*`
- `lsky` 前缀
- 旧存储 Key
- 旧数据库键
- 旧图片地址和分享链接

用户可见名称统一为 `OneimgPro`。
