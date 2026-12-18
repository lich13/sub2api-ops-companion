# 结算服务凭据接口

结算服务（sub2api-settlement）按上游实扣金额分摊费用，需要知道每个 API Key 账号实际调用的上游地址与密钥，以及 Sub2Ops 已保存的 new-api“账户访问令牌”。结算服务的数据库角色读不到 `accounts.credentials`，也不持有 Sub2API 管理员 API Key，因此 Companion 提供一个只读的内部接口，用单独的共享令牌鉴权。

## 启用

在 Companion 的 `.env`（生产为 `/srv/sub2api-ops-companion/.env`）设置：

```bash
SUB2OPS_SETTLEMENT_TOKEN=<32–256 位可见 ASCII 字符，不含空格>
```

- 未设置或留空时接口不存在，任何请求都与未知路径一样返回 404。
- 格式不符时 Companion 拒绝启动，日志只有 `startup_diagnostic resource=settlement_token error_code=invalid_format`，不输出令牌。
- 令牌只在启动时读取。修改后需要重建容器（`docker compose up -d` 或部署脚本的 `--force-recreate`），`docker compose restart` 不会读取新的 `.env`。
- 建议用 `openssl rand -hex 32` 生成 64 位十六进制值。

结算服务设置同一个值：

```bash
SETTLEMENT_COMPANION_URL=http://sub2api-ops-companion:18081
SETTLEMENT_COMPANION_TOKEN=<与 SUB2OPS_SETTLEMENT_TOKEN 相同>
```

两个容器同在 `sub2api_sub2api-network` 网络，结算服务直接访问容器名。Companion 本身不带路径前缀，公网的 `/sub2ops` 前缀由 Nginx 配置并剥离；`deploy/nginx/sub2ops.location.conf` 只转发桌面接口与 `/healthz`，内部接口经 Nginx 访问一律 404。因此 `SETTLEMENT_COMPANION_URL` 不要加 `/sub2ops`。

## 接口

`GET /api/internal/v1/settlement/upstream-credentials`

- 鉴权：`Authorization: Bearer <令牌>`，只接受一个该请求头，比较令牌摘要，耗时与令牌内容无关。缺少或错误返回 401 `{"detail":"Unauthorized"}` 与 `WWW-Authenticate: Bearer`，不说明原因；不接受 `x-api-key`。
- 其他方法（含 `HEAD`）返回 405 与 `Allow: GET`。
- 不属于 `/api/desktop/v1`，不进入桌面路由表与能力协商，没有 `x-request-id`。
- 每次请求即时查询数据库；访问令牌沿用余额设置的读取方式，`api-key-quota-config.json` 变化后的下一次请求即读到新值；接口本身不另设缓存。启用后该路径的所有响应带 `Cache-Control: no-store`。

200 响应为 `application/json`：

```json
{"accounts":[
  {"account_id":468,"name":"apizn.com","platform":"openai","parent_account_id":null,"base_url":"https://ai.example.invalid","api_key":"sk-fixture","access_token":"nap_fixture"},
  {"account_id":470,"name":"apizn.com-子账号","platform":"openai","parent_account_id":468,"base_url":"https://ai.example.invalid","api_key":"sk-fixture","access_token":null}
]}
```

- 只列未删除、`type='apikey'` 的账号，按 `account_id` 升序。
- `base_url`、`api_key` 与余额查询使用同一套生效规则：设置了父账号（`parent_account_id` 列或 `extra.parent_account_id`）的子账号整体沿用父账号凭据；父账号已删除或不存在时该子账号不列出；`extra.parent_account_id` 不是数字（且没有 `parent_account_id` 列值）的账号无法确定上游，同样不列出，也不影响其他账号。`base_url` 去掉末尾的 `/`。
- 生效后 `base_url` 或 `api_key` 为空的账号不列出。
- `parent_account_id` 为声明的父账号 ID，没有则为 `null`。
- `access_token` 取自数据目录 `api-key-quota-config.json` 中该账号 ID 自己的值（客户端“账户访问令牌”），子账号不继承父账号的令牌；未配置为 `null`。
- 保存的访问令牌格式损坏时整个请求返回 503（`余额查询凭据配置无效` 或 `余额查询配置无效`）；数据库失败返回 500 `internal_error`，日志只记错误分类。错误信息与日志不包含任何令牌或密钥。

## 轮换

1. 生成新值，同时更新 Companion `.env` 的 `SUB2OPS_SETTLEMENT_TOKEN` 与结算服务的 `SETTLEMENT_COMPANION_TOKEN`。
2. 先重建 Companion 容器，再重建结算服务容器。两者之间结算服务的请求会收到 401，下一个周期（5 分钟）恢复；结算服务应把 401 视为可重试错误。
3. 在宿主机经回环端口核对，只输出状态码、不显示令牌与响应内容，应为 `200`：

   ```bash
   sudo sed -n 's/^SUB2OPS_SETTLEMENT_TOKEN=/Authorization: Bearer /p' /srv/sub2api-ops-companion/.env \
     | curl -q --noproxy '*' -s -o /dev/null -w '%{http_code}\n' -H @- \
       http://127.0.0.1:18081/api/internal/v1/settlement/upstream-credentials
   ```

   `-q` 忽略 `.curlrc`，`--noproxy '*'` 避免令牌经环境变量中的代理发出。

4. 停用接口：清空或删除 `SUB2OPS_SETTLEMENT_TOKEN` 后重建 Companion 容器，接口恢复为 404。

## 安全

- Companion 解析配置后只保留令牌的 SHA-256 摘要用于比较；原值仍在 `.env` 与容器环境变量中，按同等机密保管。响应内容不写日志、不写审计、不进入错误信息。
- 接口只读，不修改账号或配置，也不向上游发请求。
- 该接口返回明文上游密钥：只在受控容器网络内使用，不要映射到公网或加到 Nginx；`.env` 保持仅管理员可读。
