# OneimgPro 与 AcoFork V2.2.3 对照测试报告

测试日期：2026-12-25

## 测试站点

| 站点 | 地址 | 版本/来源 |
|---|---|---|
| AcoFork 对照站 | <https://lkpro.americanscanfly.xyz> | AcoFork / 二叉树树 V2.2.3 开心版，原始 zpaq 包 |
| OneimgPro 对照站 | <https://lkrs.americanscanfly.xyz> | OneimgPro v2.4.0 基线，当前部署 v2.4.3，Rust Core + Vue Admin + Nuxt Public |

两个站点均部署在 `216.23.81.239`，使用独立容器、独立数据库/存储和独立端口，未覆盖现有 `lk.americanscanfly.xyz`。

当前部署状态：AcoFork V2.2.3 与 OneimgPro v2.4.3 均在线；OneimgPro 使用独立数据卷 `deploy_oneimg-v2-data`，已有测试账号、图片和第三方驱动配置均保留。

## 功能对比

| 功能 | AcoFork V2.2.3 | OneimgPro v2.4.0 | 结论 |
|---|---|---|---|
| 本地授权 | 任意 Key 通过，离线版本 | `license.mode=local`，任意 Key 通过 | 均可用 |
| 登录 | `/api/v2/login` 返回 Sanctum Token | `/api/v2/auth/login` 返回 Bearer Token | 均可用，路径不同 |
| 上传 | `/api/v2/upload`，必须传 `storage_id` | `/api/v2/user/photos/upload`，无需 `storage_id` | 均可用，参数不同 |
| 图片列表/详情 | `/api/v2/user/photos*` | `/api/v2/user/photos*` | 均可用 |
| 相册 | CRUD、图片批量加入/移除、标签 | CRUD、图片批量加入/移除、标签、密码 | OneimgPro 多相册密码 |
| 分享 | `{type,ids}`，支持 photo/album | `{photo_id}`，当前单图片分享 | OneimgPro 已补 `ids` 兼容字段 |
| 工单 | `{title,level,content}`，回复需 `is_notify` | `{subject}`，回复 `{content}` | OneimgPro 已补 `title/content/level` 兼容字段 |
| 探索 | 图片/用户/相册广场 | 图片/用户/相册广场 | 均可用 |
| 订单/支付 | 套餐、订单、支付回调 | 套餐、订单、优惠券、支付回调、退款 | OneimgPro 覆盖更广 |
| AI | 2.2.3 路由未包含 AI 任务 | AI 任务、扫描、导出、主题、升级 | OneimgPro 覆盖更广 |
| 后台 UI | Laravel Filament | Vue 3 + Naive UI | 两套 UI 独立 |
| 公开站 | 默认主题 | Nuxt 3 SSR | OneimgPro 可维护性更高 |

## 实测结果

### AcoFork V2.2.3

- 首页、`/admin/login`、`/api/v2/configs`、`/api/v2/license` 返回正常。
- `/api/v2/login` 返回 Token；Bearer Token 访问 `/api/v2/user/profile` 正常。
- 上传、图片列表、相册创建、相册加图、分享创建、公开分享读取、工单创建/回复/关闭通过。
- 注意：AcoFork 的 API 需要 `Accept: application/json`；v2.4.3 已在 `lkpro` 反向代理的 `/api/` 路径统一补齐该请求头，缺省 Accept 的请求现在返回 JSON 401。
- 注意：AcoFork 上传必须传 `storage_id`；OneimgPro 不需要。

### OneimgPro v2.4.0

- HTTPS 首页、`/explore`、`/albums`、`/login`、`/register`、`/upload`、`/admin/` 全部返回 200。
- 登录、图片上传、图片列表、相册、相册加图、分享、公开分享、工单创建/回复/关闭通过。
- 图片公开 `/uploads/*` 返回正确 MIME 和字节内容。
- 第三方 Mock HTTP 实测通过：
  - AI 任务请求 `/ai/chat/completions` 并完成；
  - 扫描任务请求 `/scan` 并完成；
  - 支付请求 `/pay`，返回 `mock-payment-123`，订单变为 `paid`；
  - 邮件请求 `/mail`，短信请求 `/sms`，均收到真实出站请求。

## 发现的问题与处理

### 已修复

1. **v2.4.0 Rust Dockerfile 缺少 `contracts`**
   - 干净构建时 `include_str!("../../../contracts/openapi.json")` 找不到文件。
   - 修复：Dockerfile 增加 `COPY contracts ./contracts`。

2. **Rust 构建镜像与运行镜像 glibc 不匹配**
   - `rust:1.100` 使用 Debian trixie，运行镜像使用 `debian:bookworm-slim`，启动报 `GLIBC_2.38/2.39 not found`。
   - 修复：运行镜像改为 `debian:trixie-slim`。

3. **Corepack 自动使用 pnpm 12**
   - pnpm 12 默认忽略 esbuild 安装脚本，Admin/Public 构建失败。
   - 修复：Dockerfile 固定 `pnpm@9.15.9`。

4. **Compose 端口合并与 Nuxt 运行时 API 地址**
   - 基础 Compose 的端口与覆盖端口合并，导致 Admin 仍绑定被占用的 5173。
   - 基础 Compose 未设置 `NUXT_PUBLIC_API_BASE`，浏览器可能访问 `127.0.0.1:18090`。
   - 修复：部署覆盖使用 `ports: !override`；Compose 增加 `NUXT_PUBLIC_API_BASE` 和可配置 `ONEIMG_PUBLIC_BASE_URL`。

5. **AcoFork 请求字段兼容**
   - AcoFork 分享使用 `{type,ids}`，工单使用 `{title,level,content}`。
   - 修复：OneimgPro 的 `ShareRequest` 和 `TicketRequest` 增加兼容字段。

6. **健康检查版本元数据不一致**
   - `/health` 原先把 Cargo 包版本 `0.1.0` 写死返回，而设置和授权接口返回运行时版本 `2.5.2`，会导致监控和发布核验误判。
   - 修复：健康检查改为读取运行时配置版本。

### v2.4.3 生产风险修复

1. **支付回调验签**
   - 回调读取原始请求体，按支付驱动配置的 `webhook_secret`、`signature_secret`、`signature_key`、`signing_secret`、`secret` 或 `webhook.secret` 校验 HMAC-SHA256。
   - 支持 `X-Signature`、`X-Oneimg-Signature`、`X-Payment-Signature`、`X-Hub-Signature-256`、`X-Signature-256` 及 `sha256=` 前缀；缺失签名返回 400，错误签名返回 401。

2. **AI 多模态**
   - AI 任务会读取关联图片，并以 OpenAI-compatible `content` 数组发送文本和 `image_url`（`data:{mime};base64,...`）。
   - 无图片任务继续使用文本字符串，保持兼容。

3. **流式 ZIP**
   - 本地存储直接使用 `ZipWriter` 写入最终文件，图片通过流式复制写入。
   - 远程存储先写临时 ZIP，再通过 64 KiB 分块上传，成功或失败都会清理临时文件。

4. **相册密码 UI**
   - Nuxt 相册详情页支持密码输入、错误提示、提交状态和成功后刷新图片。
   - 公开相册保持原行为，受保护相册调用后端密码参数。

5. **Accept 兼容**
   - Core 对 `/api/` 请求缺失或非 JSON 的 Accept 统一规范化为 `application/json`。
   - `lkpro` 与 `lkrs` 的 nginx `/api/` 代理同时补齐 Accept，AcoFork 缺省 Accept 请求不再返回 HTML 500。

### v2.4.3 回归结果

回归脚本：`scripts/verify-v2.4.3.sh`

- Accept 缺省、`application/json`、`text/html`、`*/*` 均返回 JSON；AcoFork 缺省 Accept 返回 JSON。
- 相册密码 API 的无密码、错误密码、正确密码和 unlock 全部通过；Nuxt SSR 页面渲染密码表单。
- AI Mock 捕获到 `image_url` 和 `data:image/png;base64,`，任务完成。
- ZIP 导出下载成功，归档包含 3 个条目且完整性校验通过。
- 支付回调缺失签名返回 400、错误签名返回 401、正确 HMAC-SHA256 返回 200 并置订单为 `paid`。
- Rust 单元测试 6 项通过；Public `typecheck` 通过。

### 仍需注意的兼容性边界

- AcoFork 2.2.3 与 OneimgPro 的数据库 schema、ID 类型和部分响应结构不同，不能直接互换数据库；当前按新项目独立部署。
- 支付回调验签依赖支付驱动配置中的 secret；未配置 secret 的旧驱动仍保持兼容，但生产环境应显式配置。

## 结论

OneimgPro 的核心链路、第三方 HTTP 驱动、公开站和管理后台均可运行，功能覆盖范围比 AcoFork V2.2.3 更广；v2.4.3 已补齐支付验签、AI 多模态、流式导出、相册密码 UI 和 Accept 兼容。AcoFork V2.2.3 适合作为功能参考和旧版体验基线，不适合作为 OneimgPro 的直接数据库替代。
