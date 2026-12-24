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
