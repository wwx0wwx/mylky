# OneimgPro（基于兰空图床 2.5.2）Rust 后端重写与前端替换计划

## 1. 文档目的

本文档定义 OneimgPro（基于兰空图床 2.5.2）的兼容重写路线：

- 后端最终使用 Rust。
- 第一版保留 PHP/Filament 作为后台 UI 壳层，先完成 Rust 核心替换。
- 第二版使用 Vue 3 + TypeScript 替换后台和公开站前端。
- 第二版完成后删除 PHP、Laravel、Filament 和旧运行环境。

目标不是把现有 PHP 文件逐行翻译成 Rust，而是以 2.5.2 的实际行为为基准，建立一套 API 兼容、数据兼容、文件兼容的新后端。

### 1.1 已定工程决策

以下决策作为本项目的执行基线，不再在开发过程中重新选择：

| 项目 | 固定决策 |
|---|---|
| Rust 后端 | Axum + Tokio + SQLx |
| 第一版后台 | PHP/Filament/Livewire UI Shell |
| 第一版公开站 | 保留现有 DefaultTheme |
| 第二版管理后台 | Vue 3 + TypeScript + Vite + Naive UI |
| 第二版公开站 | Nuxt 3 + Vue 3 + TypeScript，开启 SSR |
| 品牌名 | 用户可见品牌统一为 `OneimgPro`；`/api/v2`、`lsky` 前缀、旧存储 Key 和旧数据库键作为兼容标识保留 |
| 包管理器 | pnpm |
| 管理后台脚手架 | 自建 Vue 管理后台；Vben Admin 仅作为页面参考，不作为运行时依赖 |
| 公开站部署 | 允许保留 Nuxt SSR 的 Node 进程；Node 不承载业务逻辑 |
| 数据库正式支持 | MySQL 8.0+/MariaDB 10.6+ 和 SQLite 3 |
| PostgreSQL/SQL Server | 不在第一版、第二版验收范围内；数据库访问层保留扩展能力 |
| 兼容 API | 永久保留 `/api/v2/*` |
| 新前端 API | 使用 `/api/v3/*` |
| PHP 壳层 API | 使用 `/internal/v1/admin/*` |
| 浏览器认证 | HttpOnly Cookie + CSRF |
| 第三方 API 认证 | Bearer Token |
| 第一版 PHP 数据访问 | 只允许 Filament 列表和详情只读查询数据库；所有写操作和副作用必须调用 Rust |
| 第一版 PHP 数据库权限 | PHP 使用只读数据库账号；Rust 使用读写数据库账号 |
| 队列 | Redis Streams + Rust Worker |
| 定时任务 | 独立 Rust Scheduler 进程 |
| 本地授权 | 默认启用 `license.mode=local`，任意 Key 通过，版本固定为 2.5.2 |
| 远程授权 | 保留 `license.mode=remote` 实现，不作为第一版默认路径 |
| 存储驱动 | 第一版实现现有全部驱动；本地存储和 S3 为必做实机验收，其余驱动使用契约测试和模拟服务验收 |
| 支付驱动 | 第一版实现现有全部驱动；支付沙箱或模拟回调为必做验收 |
| 主题系统 | 第一版完整保留现有主题管理；第二版公开站使用新主题 SDK，并提供旧主题包导入器，旧编译 JS 不直接执行 |
| 第一版完成标准 | Rust 接管全部业务写入、队列和定时任务，PHP 只保留 UI 和只读查询 |
| 第二版完成标准 | 删除 PHP、Laravel、Filament、Livewire 和 PHP Session |

### 1.2 不在本轮范围内

以下内容不阻塞第一版和第二版验收：

- PostgreSQL 和 SQL Server 的完整兼容测试。
- 移动端原生 App。
- 新的对象存储或支付驱动。
- 将 Rust 后端拆成微服务。
- 将 Vue/Nuxt 前端改成 Rust WASM 前端。
- 旧主题编译 JS 的直接执行兼容；第二版通过主题导入器转换旧主题配置和资源。

## 2. 基准与参考资料

### 2.1 唯一行为基准

当前解码版作为 2.5.2 的行为基准：

- 源码：`/home/lsky-pro-decode/decoded`
- 审计报告：`/home/lsky-pro-decode/AUDIT_REPORT.md`
- 当前测试站：`https://lk.americanscanfly.xyz`

已确认规模：

- 约 659 个应用 PHP 文件。
- 223 条路由。
- 39 个模型。
- 51 个数据库迁移。
- 24 个 Filament Resource。
- 后台包含大量 Filament/Livewire 页面。
- 公开主题 `DefaultTheme` 使用已编译的 Vue 资源。

### 2.2 社区参考

社区版本只用于交叉验证，不作为 2.5.2 的最终规范：

- AcoFork/二叉树树的 2.2.3 开心版：证明授权校验可以本地化，版本检查可以固定为当前版本。
- `clawpai/lsky-pro`：2.2.3/2.3 社区 fork，包含 Vue API SDK、路由、模型和测试，可用于核对接口命名和功能边界。

社区版与 2.5.2 存在明显差异，2.5.2 新增了主题、AI 任务、图片导出、订单支付、通知等结构。遇到冲突时以 2.5.2 解码版和实际测试结果为准。

## 3. 总体原则

1. **兼容优先**：先保证现有客户端、图片地址、分享链接、支付回调和后台操作可用，再考虑优化。
2. **Rust 独占写入**：切换后，数据库写入和业务副作用只由 Rust 负责。
3. **按路由确定唯一归属**：同一接口在任一时刻只能由 PHP 或 Rust 其中一方处理，不做双写。
4. **PHP 只做 UI 壳**：第一版允许 PHP 渲染页面，但不允许继续堆积业务逻辑。
5. **文件不先搬迁**：保留现有存储 Key、目录结构、URL 规则和签名规则。
6. **契约先行**：先建立路由、请求、响应、错误和副作用清单，再开始实现。
7. **可回滚**：每个阶段都能通过路由开关切回 PHP。
8. **测试使用 PHP 作为 Oracle**：同一请求分别发给 PHP 和 Rust，对比状态码、结构、字段和副作用。

## 4. 目标架构

### 4.1 第一版：Rust Core + PHP UI Shell

```text
浏览器
  │
  ├─ 公开主题 DefaultTheme ───────────────┐
  │                                      │
  └─ /admin、/install ── PHP UI Shell ───┤
                                         ▼
                                  Rust Core / API
                                  ├─ 认证与权限
                                  ├─ 图片与文件
                                  ├─ 订单与支付
                                  ├─ AI 与扫描
                                  ├─ 队列与定时任务
                                  ├─ 数据库
                                  └─ Redis / 对象存储
```

第一版保留：

- PHP/Filament/Livewire 后台页面。
- PHP 安装页面和必要的 Blade 页面。
- 现有 `DefaultTheme` 公开主题。

第一版由 Rust 接管：

- `/api/v2` 兼容 API。
- 文件上传、下载、图片处理和分享。
- 用户、权限、套餐、订单、支付。
- AI、扫描、导出、通知和升级任务。
- 数据库写入、队列和定时任务。
- 本地授权逻辑。

### 4.2 PHP UI Shell 的职责边界

允许 PHP 做：

- 渲染 Filament/Livewire/Blade 页面。
- 维护后台登录 Session。
- 处理页面 CSRF。
- 调用 Rust 内部管理 API。
- 展示表格、表单、弹窗、筛选器和统计卡片。
- 过渡期只读查询数据库，用于减少 Filament 改造量。

禁止 PHP 做：

- 新增业务规则。
- 直接写入业务表。
- 运行 Laravel 队列和定时任务。
- 处理支付回调、存储回调、AI 任务和导出任务。
- 执行图片处理、文件移动和扫描。
- 继续新增模型事件、Observer、Listener 和业务 Service。
- 在控制器中判断授权模式。

### 4.3 第二版：Rust Core + Vue/TypeScript 前端

```text
浏览器
  ├─ 公开站：Nuxt 3 + Vue 3 + TypeScript（SSR）
  ├─ 管理后台：Vue 3 + TypeScript + Vite（SPA）
  └─ 第三方客户端：Bearer Token API
                         │
                         ▼
                    Rust Core / API
```

第二版完成后：

- 不再需要 PHP。
- 不再需要 Laravel Session。
- 不再需要 Filament 和 Livewire。
- 公开站由 Nuxt SSR 负责 SEO。
- 管理后台由 Vue SPA 负责交互。
- Rust 仍然是唯一业务后端。

## 5. 技术栈

### 5.1 Rust 后端

- Web：Axum + Tokio + Tower。
- 数据库：SQLx。
- 缓存与队列：Redis。
- API 文档：utoipa/OpenAPI。
- 日志与追踪：tracing + OpenTelemetry。
- HTTP 客户端：reqwest。
- 存储：opendal 作为统一存储抽象；opendal 不支持的驱动单独实现。
- 图片：libvips 作为主处理引擎，image 用于格式识别和轻量处理，补充 EXIF、字体和缩略图处理。
- 压缩包：zip。
- 邮件：lettre。
- 队列：Redis Streams + 专用 Worker。
- 定时任务：独立 Scheduler 进程。

正式支持 MySQL 8.0+/MariaDB 10.6+ 和 SQLite 3。MySQL/MariaDB 用于生产验收，SQLite 用于安装流程、单元测试和小型部署。PostgreSQL、SQL Server 不进入第一版和第二版验收。

### 5.2 第二版前端

- 公开站：Nuxt 3 + Vue 3 + TypeScript，开启 SSR。
- 管理后台：Vue 3 + TypeScript + Vite。
- UI 组件：Naive UI。
- 状态管理：Pinia。
- 服务端数据请求：TanStack Query for Vue。
- 表格：TanStack Table。
- 表单校验：Zod。
- API 类型：由 Rust OpenAPI 生成 TypeScript Client。
- 富文本：TipTap。
- 图片编辑：Cropper.js 负责裁剪和旋转，Fabric.js 负责水印和文字叠加。
- 实时任务：SSE 负责任务进度，WebSocket 负责通知。
- 图表：ECharts。
- 样式：Tailwind CSS + 统一设计 Token。

Vben Admin 只作为页面结构参考，不作为运行时依赖。

### 5.3 工程目录

新工程使用单仓库管理，目录固定如下：

```text
lsky-rs/
├─ Cargo.toml
├─ rust-toolchain.toml
├─ crates/
│  ├─ domain/                 # 领域模型、值对象、业务规则
│  ├─ application/            # 用例、事务边界、DTO
│  ├─ infrastructure/         # 数据库、Redis、对象存储、第三方客户端
│  ├─ api-http/               # /api/v2 和 /api/v3
│  ├─ admin-api/              # /internal/v1/admin
│  ├─ worker/                 # 异步任务
│  ├─ scheduler/              # 定时任务
│  ├─ migrate/                # 数据库迁移和基线校验
│  └─ contract-tests/         # PHP/Rust 契约测试
├─ apps/
│  ├─ admin/                  # Vue 3 + TypeScript 管理后台
│  └─ public/                 # Nuxt 3 公开站
├─ contracts/
│  ├─ routes.csv
│  ├─ openapi.yaml
│  └─ fixtures/
├─ deploy/
│  ├─ docker-compose.yml
│  ├─ nginx/
│  └─ systemd/
├─ scripts/
├─ docs/
└─ tests/
   ├─ e2e/
   ├─ integration/
   ├─ migration/
   └─ security/
```

第一版只创建 `crates/`、`contracts/`、`deploy/` 和 `tests/`；第二版再创建 `apps/admin` 和 `apps/public`。第一版不得提前把前端代码放进 Rust crate。

### 5.4 构建与质量门禁

每个阶段合并前必须通过以下命令：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
```

第二版增加：

```bash
pnpm install --frozen-lockfile
pnpm lint
pnpm typecheck
pnpm test
pnpm build
pnpm exec playwright test
```

集成测试必须使用真实 MySQL/MariaDB、Redis 和对象存储容器。SQLite 只用于单元测试和安装流程测试，不能替代 MySQL/MariaDB 的验收。

### 5.5 开发与切换规则

- `main` 分支始终保持可部署。
- 每个功能切片使用独立分支，合并前必须附带契约测试。
- 路由归属通过配置项 `routing.owner.<route>` 控制，值为 `php` 或 `rust`。
- 生产切换只修改路由归属，不修改业务代码。
- 数据库迁移采用 expand/contract：先加字段和双读，再切写入，最后删旧字段；删除字段不得与首次加字段放在同一版本。
- 第一版 PHP 只允许新增 UI 代码和只读查询代码，禁止新增业务 Service、Observer、队列任务和迁移。
- 第一版所有业务副作用必须由 Rust 执行，包括文件写入、支付回调、邮件、短信、AI 和导出。
- 第二版前端不得直接访问数据库，只通过 Rust API 获取数据。

## 6. API 设计

### 6.1 API 分层

- `/api/v2/*`：保留给现有客户端、第三方集成和兼容测试。
- `/internal/v1/admin/*`：供 PHP UI Shell 和后续管理后台使用。
- `/api/v3/*`：供新前端使用的页面数据模型接口。
- 支付、OAuth、存储和第三方回调：保留原路径或提供兼容重定向。

### 6.2 契约要求

每个接口必须记录：

- 方法和路径。
- 认证方式和权限。
- 请求字段、类型、默认值和校验规则。
- 响应字段、分页、排序和过滤规则。
- 错误结构和状态码。
- 数据库副作用。
- 文件副作用。
- 队列任务。
- 外部服务调用。
- 幂等要求。

使用 OpenAPI 管理契约，并生成 TypeScript 客户端。服务端校验始终是最终依据，前端校验只用于改善体验。

### 6.3 浏览器认证

- 浏览器使用 HttpOnly Cookie + CSRF。
- 第三方 API 客户端使用 Bearer Token。
- 不把长期 Token 放在 `localStorage`。
- PHP UI Shell 使用短期桥接 Token 调用 Rust，不直接共享 Laravel Session。

## 7. 第一版阶段计划

### 阶段 0：契约冻结与测试底座

目标：把 2.5.2 的行为变成可重复验证的契约。

工作内容：

- 导出全部路由和控制器清单。
- 标记公开、用户、后台、文件、回调和内部接口。
- 建立接口矩阵和功能矩阵。
- 生成第一版 OpenAPI。
- 用 PHP 测试站录制 golden 响应。
- 准备固定种子数据、测试用户、测试图片和测试订单。
- 搭建 PHP/Rust 双跑测试脚本。
- 建立 Playwright 测试框架。
- 明确每个模块的唯一写入方和切换开关。

交付物：

- `contracts/routes.csv`
- `contracts/openapi.yaml`
- `contracts/fixtures/`
- `docs/feature-matrix.md`
- PHP/Rust 契约测试脚本

退出条件：

- 223 条路由全部有分类和负责人。
- 每条路由都有请求/响应样例或明确的代理说明。
- 至少一个完整业务流程可以用 PHP 和 Rust 双跑对比。

### 阶段 1：Rust 基础层、认证与设置

目标：建立可以独立运行的 Rust 核心服务。

工作内容：

- Axum 服务骨架。
- 配置加载和环境变量兼容。
- 统一错误结构和 JSON 响应。
- SQLx 数据访问层。
- 日志、追踪、健康检查和指标。
- 用户、Token、权限和用户组。
- 登录、注册、验证码、重置密码和 OAuth。
- 设置读写。
- 安装流程。
- 本地授权模式。
- PHP UI Shell 到 Rust 的内部认证桥接。

退出条件：

- 登录、注册、Token、权限和设置通过契约测试。
- 安装流程可在空数据库上完成。
- 本地授权模式不发起任何外部请求。
- 任意 License Key 可以通过安装。
- PHP 后台可以通过桥接 Token 调用 Rust。

### 阶段 2：媒体核心

目标：完成最核心、最高风险的上传、图片和文件能力。

工作内容：

- 本地存储。
- S3、OSS、COS、Qiniu、Upyun、FTP、SFTP、WebDAV、DogeCloud 存储驱动。
- 上传、分片上传和失败重试。
- 图片 CRUD。
- 相册、标签、分享和私人链接。
- 探索图片、用户和相册。
- 缩略图、水印、文字、EXIF 和方向处理。
- 图片扫描。
- 自动删除。
- 文件下载、Range、缓存头和签名 URL。
- 图片处理任务队列。

退出条件：

- 上传、下载、删除和分享全流程通过。
- 文件 Range 请求、签名过期和缓存头符合预期。
- 图片尺寸、格式、EXIF、方向和水印位置通过 golden 测试。
- 至少完成本地存储和对象存储两类实机测试。
- 大文件不会一次性读入内存。

### 阶段 3：用户、套餐与计费

目标：完成用户容量、套餐、订单和支付闭环。

工作内容：

- 用户组和容量。
- 套餐、价格、套餐组和续费。
- 优惠券。
- 订单和订单支付记录。
- 支付宝、微信、Stripe、PayPal、EPay、UniPay 支付驱动。
- 支付回调和退款相关流程。
- 订单超时关闭。
- 配额竞争和并发上传限制。

退出条件：

- 支付沙箱或模拟回调通过。
- 重复回调不会重复入账。
- 并发上传不会突破容量限制。
- 订单关闭、支付成功和续费状态一致。
- 金额单位、币种和舍入规则与 PHP 一致。

### 阶段 4：内容、社区与工单

目标：替换公告、页面、反馈、工单和社区互动。

工作内容：

- 公告和页面。
- 反馈。
- 工单和回复。
- 举报和违规。
- 点赞。
- 探索用户、相册和图片。
- 邮件、短信和站内通知。
- 后台内容管理接口。

退出条件：

- 对应后台页面和用户端操作全部通过。
- 权限矩阵没有越权。
- 邮件和短信可以使用捕获服务验证。
- 工单通知、回复和状态流转正确。

### 阶段 5：AI、导出、主题和升级

目标：完成外围但复杂的异步能力。

工作内容：

- AI Provider 和模型列表。
- AI 任务、AI 增强、描述和标签生成。
- 图片导出、XLSX、ZIP、下载、重试和删除。
- 主题设置、导入、导出和删除。
- 升级探测、下载、重试和清理。
- 邮件和短信任务。
- 失败任务、重试和死信处理。

退出条件：

- Mock AI 和至少一个真实 Provider 冒烟通过。
- 大文件导出采用流式处理。
- 任务崩溃后可以重试或恢复。
- 主题导入导出与 PHP 格式兼容。
- 升级检查在本地授权模式下固定为当前版本。

### 阶段 6：第一版切换

目标：让 Rust 成为唯一业务后端，PHP 只保留 UI 壳。

工作内容：

- 数据库迁移和基线校验。
- 文件清单和校验和比对。
- 路由逐步切换。
- PHP 队列排空后迁移待处理任务。
- PHP 只读查询切换到 Rust 管理 API。
- 影子流量和性能测试。
- 备份、恢复和回滚演练。
- 关闭 PHP 的写入、队列和定时任务。

退出条件：

- 所有业务写入由 Rust 完成。
- PHP 不再运行队列和定时任务。
- PHP 不再执行图片处理、支付和导出。
- 全功能矩阵无非预期 5xx。
- 迁移前后数据数量、金额、文件和分享链接一致。
- 可以通过路由开关回滚到 PHP。

第一版最终形态：

```text
Rust Core
+ PHP Filament UI Shell
+ 现有 DefaultTheme
```

## 8. 第二版阶段计划

第二版在第一版 API 稳定且阶段 6 门禁通过后开始，不等待低优先级驱动完成。

### 阶段 7：Vue 管理后台

目标：替换 Filament，删除后台对 PHP 的依赖。

工作内容：

- Vue 3 + TypeScript + Vite 管理后台。
- 登录、权限菜单和路由守卫。
- 通用 CRUD 资源框架。
- 通用表格、筛选、分页和批量操作。
- 动态表单和 JSON Schema 驱动配置。
- 图片上传和图片编辑。
- 存储、支付、短信、扫描和 AI 驱动配置页。
- 仪表盘、统计图表和系统信息。
- AI 任务、导出任务和升级任务进度。
- 与 Rust OpenAPI 自动生成的客户端对接。

交付物：

- `apps/admin`
- 管理后台 E2E 测试
- 权限和菜单矩阵
- 与 Filament 页面的逐页对照清单

退出条件：

- 24 个 Filament Resource 和所有自定义页面都有对应页面或明确合并方案。
- 每个后台操作都调用 Rust API。
- 管理后台不再依赖 PHP Session。
- 视觉回归和主要浏览器测试通过。

### 阶段 8：Nuxt 公开站

目标：替换现有公开主题，获得可维护的前端代码。

工作内容：

- Nuxt 3 + Vue 3 + TypeScript。
- 首页、登录、注册、上传、图片详情、相册、探索和分享页。
- SSR、Meta、Open Graph、Canonical 和 Sitemap。
- 图片上传、拖拽、进度和失败重试。
- 图片编辑、裁剪、旋转和水印预览。
- AI 任务和导出任务进度。
- 响应式布局、无障碍和国际化。
- 旧 URL、旧分享链接和旧图片地址兼容。

退出条件：

- 公开站主要页面 SSR 正常。
- 分享页和图片页 SEO 元数据正确。
- 旧地址可以访问或重定向。
- 上传、图片编辑、分享和 AI 任务全流程通过。
- 移动端和主要桌面浏览器通过视觉回归。

### 阶段 9：删除 PHP 与最终切换

目标：完成纯 Rust 后端 + Vue/TypeScript 前端的最终形态。

工作内容：

- 删除 PHP UI Shell。
- 删除 Filament、Livewire 和 Laravel 依赖。
- 删除 PHP Session 和桥接 Token。
- 将 `/admin` 切换到 Vue SPA。
- 将公开站切换到 Nuxt。
- 将所有用户可见品牌从兰空图床/Lsky Pro 改为 `OneimgPro`，包括安装页、后台标题、公开站标题、邮件模板、通知、默认主题、OpenAPI 标题和 CLI 输出。
- 保留 `/api/v2`、`lsky` 前缀、旧存储 Key、旧数据库键和旧 URL 作为兼容标识，不在品牌切换时重命名。
- 清理旧 Nginx 路由。
- 更新部署文档、备份和回滚文档。
- 完成最终安全、性能和恢复演练。

退出条件：

- 生产环境不再运行 PHP。
- 管理后台和公开站都由新前端提供。
- Rust 是唯一业务后端。
- 所有用户可见品牌均为 `OneimgPro`，旧兼容标识仍可使用。
- 备份恢复和版本回滚演练通过。
- 监控、日志、告警和任务面板可用。

## 9. 数据与文件迁移规则

### 9.1 数据库

- 以现有 2.5.2 表结构为基线。
- 尽量保留表名、字段名、索引名和 JSON 设置键。
- 保留多态关联类型，例如 `taggables`、`shareables` 和 `album_photo`。
- 金额使用整数分或十进制，不使用浮点数。
- 保留现有时间戳、软删除和状态枚举语义。
- 切换期间同一张表只能有一个写入方。
- 先排空 Laravel 队列，再迁移待处理任务。

### 9.2 文件

- 保留现有存储桶、目录前缀和文件 Key。
- 保留图片 URL、分享 URL 和签名规则。
- 迁移前生成文件清单和校验和。
- 不在 API 兼容验证完成前搬动原文件。
- 删除图片时同时校验数据库记录、缩略图和对象存储对象。

### 9.3 会话和 Token

- 第一版保留 PHP 后台 Session，但通过桥接 Token 调用 Rust。
- 第二版改为 Rust 管理的 HttpOnly Cookie Session。
- 第三方 API 继续使用 Bearer Token。
- Token 过期、撤销、权限范围和刷新行为必须有测试。

## 10. 本地授权设计

授权逻辑集中在 Rust 的 `LicenseService`，不要散落在控制器中。

固定配置：

```text
license.mode = local | remote | disabled
license.local.accept_any_key = true
license.local.version = "2.5.2"
license.local.update_channel = local
```

本地模式行为：

- 安装时任意 License Key 通过。
- 版本检查固定返回当前版本。
- 临时授权 Token 本地生成。
- 不访问官方授权服务器。
- 升级检查不因离线而失败。

第一版和第二版默认使用 `local` 模式。`remote` 模式必须实现并通过测试，但不得成为默认路径。授权逻辑与业务功能隔离，禁止在控制器中写授权条件判断。

## 11. 测试与验收

### 11.1 契约测试

- PHP 和 Rust 对同一请求返回的状态码一致。
- JSON 结构和关键字段一致。
- 分页、排序、过滤和错误信息一致。
- 文件响应头、Range 和缓存行为一致。
- 支付、OAuth 和存储回调幂等。

### 11.2 UI 测试

- 第一版使用未修改的 Filament 页面做 Playwright 测试。
- 第二版使用新 Vue 管理后台和 Nuxt 公开站做 E2E。
- 每个菜单、主要按钮、表单和批量操作都有测试。
- 关键页面做截图和视觉回归。

### 11.3 集成测试

- 本地存储。
- MinIO/S3。
- SFTP 或 WebDAV。
- 支付沙箱或模拟回调。
- Mock AI 和至少一个真实 AI Provider。
- 邮件和短信捕获服务。
- Redis 队列、重试和死信。

### 11.4 图片测试

- 尺寸、格式、EXIF、方向和缩略图。
- 水印位置、透明度和字体。
- 大图、长图、透明图、动图和异常文件。
- 处理失败时的原图保留和错误记录。

### 11.5 迁移测试

- 表行数和关键字段校验和。
- 订单金额和支付记录。
- 图片数量、缩略图和对象存储清单。
- 分享链接、图片 URL 和签名 URL。
- Token、用户权限和套餐容量。

### 11.6 安全测试

- 权限矩阵和 IDOR。
- 路径穿越和 Zip Slip。
- 上传文件类型和伪装文件。
- SSRF。
- 签名 URL 过期和越权。
- 支付回调伪造和重复回调。
- 速率限制、CSRF 和 Cookie 属性。

### 11.7 性能测试

- 图片列表和探索页。
- 大文件上传和下载。
- 并发上传和容量竞争。
- ZIP/XLSX 导出。
- 队列吞吐和失败恢复。
- 内存占用和流式处理。

### 11.8 离线授权测试

- 断网启动。
- 任意 License Key 安装。
- 版本检查固定当前版本。
- 不产生授权服务器出站请求。

## 12. 风险与应对

| 风险 | 影响 | 应对 |
|---|---|---|
| Filament 与 Eloquent 耦合 | PHP 壳层难以彻底移除 | 第一版限制 PHP 只读，所有写入走 Rust；第二版逐页替换 |
| Laravel 魔术行为 | 模型事件、Observer、Policy 容易遗漏 | 先盘点事件和副作用，再移植到 Rust Service |
| 第三方驱动差异 | 支付、存储、AI 行为不一致 | 抽象 Trait，建立统一驱动测试套件 |
| 图片处理结果差异 | 缩略图、水印和格式不一致 | 使用 golden 测试，按驱动保留兼容模式 |
| 队列语义差异 | 任务重复、丢失或卡死 | 幂等键、重试、死信、任务状态表 |
| 前端重写范围扩大 | 第二版延期 | 先做管理后台，再重写公开站；公共组件和 API Client 复用 |
| 主题兼容 | 旧主题包失效 | 第二版通过主题导入器转换旧主题配置和资源，旧编译 JS 不直接执行 |
| 数据库兼容 | SQLite/MySQL 行为差异 | 以 MySQL/MariaDB 为生产验收基线，SQLite 只覆盖安装和单元测试 |
| 授权逻辑分散 | 升级和维护困难 | 统一 LicenseService 和配置模式 |
| 社区版本差异 | 误把 2.2.3 行为当成 2.5.2 | 2.5.2 解码版和实际测试为唯一基准 |

## 13. 人员与工期估算

固定角色：

- 1 名 Rust 后端工程师。
- 1 名熟悉原 PHP 业务的工程师，负责契约、PHP 壳层和验收。
- 第二版增加 1–2 名 Vue/TypeScript 前端工程师。
- 测试和运维按阶段投入。

工期基准：

- 第一版 Rust 后端 + PHP UI Shell：约 18–24 周。
- 第二版管理后台：约 8–12 周。
- 第二版公开站：约 6–10 周。
- 前端和后端按阶段并行，但前端不得早于对应 API 契约冻结。
- 2–3 人团队整体约 6–9 个月。
- 单人全栈约 9–12 个月。

工期不包含第三方支付、对象存储和 AI Provider 的账号申请、审核和实机联调等待时间。

## 14. 执行参数与操作顺序

### 14.1 固定运行参数

| 参数 | 固定值 |
|---|---|
| Rust 服务默认端口 | `18090` |
| Vue 管理后台开发端口 | `5173` |
| Nuxt 公开站开发端口 | `3000` |
| PHP UI Shell 端口 | 沿用现有 PHP-FPM/Nginx |
| Redis | 独立逻辑库，队列使用 `lsky:queue:*` 前缀 |
| 对象存储 | 沿用现有 Bucket 和 Key 前缀 |
| 数据库迁移 | Rust 使用 `sqlx migrate`，切换后禁止 PHP 执行迁移 |
| 日志格式 | JSON，包含 request_id、user_id、route、job_id |
| API 文档 | `/api/v2/openapi.json` 和 `/api/v3/openapi.json` |

### 14.2 必须按顺序执行的步骤

1. 在 `contracts/routes.csv` 冻结 223 条路由，标记 PHP 或 Rust 的唯一归属。
2. 在 `contracts/openapi.yaml` 冻结 `/api/v2` 契约，并生成 PHP golden fixtures。
3. 创建 `lsky-rs` 仓库和阶段 0 的目录、CI、数据库、Redis、对象存储测试容器。
4. 完成阶段 1 的 Rust 基础层、认证、设置、安装和本地授权，通过门禁后进入阶段 2。
5. 完成阶段 2 的媒体核心，先本地存储，再 S3，再其余存储驱动。
6. 完成阶段 3 的计费，完成阶段 4 的内容和工单，完成阶段 5 的 AI、导出、主题和升级。
7. 执行阶段 6 的数据库迁移、文件校验、路由切换和回滚演练，发布第一版。
8. 第一版稳定运行后创建 `apps/admin`，完成阶段 7 的 Vue 管理后台。
9. 管理后台稳定后创建 `apps/public`，完成阶段 8 的 Nuxt 公开站。
10. 执行阶段 9，删除 PHP、Laravel、Filament、Livewire 和 PHP Session，发布第二版。

每个阶段只有同时满足“交付物存在、门禁命令通过、阶段退出条件全部满足”后才能进入下一阶段。阶段未通过时不得开始下一阶段，也不得用临时脚本绕过门禁。

## 15. 最终完成定义

项目完成时应满足：

- Rust 是唯一业务后端和唯一数据库写入方。
- 第一版的 PHP UI Shell 已删除。
- 管理后台由 Vue 3 + TypeScript 提供。
- 公开站由 Nuxt 3 + Vue 3 + TypeScript 提供。
- 所有用户可见品牌均为 `OneimgPro`。
- 旧图片地址、分享链接和必要回调地址仍可用。
- 本地授权模式可离线运行。
- 全功能矩阵、契约测试、E2E、迁移、安全和性能测试通过。
- 备份恢复、升级和回滚流程完成演练。
- 部署文档、接口文档和运维文档齐全。

