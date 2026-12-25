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

受密码保护的相册不会出现在公开探索和用户公开图片列表中。访问其图片详情、
原文件、缩略图及 `/uploads/*` 地址时，需要提供 `?password=<相册密码>`；
缺少或错误密码返回 `400`。

照片上传文件必须能被解码为 PNG、JPEG、GIF 或 WebP 图片；非图片内容返回
`400`。
