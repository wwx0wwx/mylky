# OneimgPro API

- 兼容 API：`/api/v2/*`
- 新前端 API：`/api/v3/*`
- 管理 API：`/internal/v1/admin/*`
- 旧客户端 API：`/api/v1/*`
- 在线契约：`/api/v2/openapi.json`、`/api/v3/openapi.json`
- 完整契约：`contracts/openapi.yaml`、`contracts/openapi.json`

浏览器认证使用 HttpOnly `oneimg_session` Cookie 和 `oneimg_csrf` 双提交头；
第三方客户端使用 `Authorization: Bearer <token>`。写接口成功响应可能直接
返回资源对象，也可能返回 `{ "data": ... }`，以 OpenAPI 和 fixtures 为准。

受密码保护的相册不会出现在公开探索和用户公开图片列表中。先向
`POST /api/v2/explore/albums/{id}/unlock`（或照片对应的 `/unlock` 别名）
提交 `{"password":"<相册密码>"}`；成功响应包含 `album_id`、`unlocked` 和
`grant.token`、`grant.expires_at`。随后访问图片详情、原文件、缩略图及
`/uploads/*` 地址时，在请求头中提供 `X-Album-Grant: <grant.token>`。
缺少、错误或过期的授权返回 `400`；密码和授权令牌不应放在 URL 查询参数中。
所有者及管理员仍可使用其正常身份认证，无需相册授权令牌。

Rust/Axum 的文件路由写作 `/uploads/{*path}`；OpenAPI 中对应表示为
`/uploads/{path}`，其中 `path` 可包含斜杠。

照片上传文件必须能被解码为 PNG、JPEG、GIF 或 WebP 图片；非图片内容返回
`400`。
