# OneimgPro 支付驱动配置

支付驱动通过 `/internal/v1/admin/payment-drivers` 管理，至少需要 `name`、`driver` 和 `config`。

## 通用 HTTP 配置

`config.checkout_url` 存在时，Rust 会向该地址发送 JSON：

```json
{
  "order_id": "order-id",
  "amount_cents": 1000,
  "provider": "epay",
  "driver": "epay",
  "config": {}
}
```

响应中的 `transaction_id`、`id` 或 `trade_no` 会作为支付交易号。

## Stripe

```json
{
  "checkout_url": "https://api.stripe.com/v1/payment_intents",
  "secret_key": "sk_test_...",
  "currency": "usd"
}
```

Stripe 分支使用 Bearer secret key 和表单参数 `amount`、`currency`、
`metadata[order_id]`。

## 本地模拟

没有 `checkout_url` 时，`mock` 及任意驱动都会生成本地交易号并完成支付，
适合安装验收和回调幂等测试。支付宝、微信、PayPal、EPay、UniPay 等驱动
可先配置各自的 HTTP checkout adapter，再接入真实沙箱。
