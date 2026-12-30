# 部署

结算中心编入 Sub2Ops 服务端：同一个镜像、进程与端口，没有单独的容器。构建、镜像与 Compose 见[根目录 README](../../README.md)，这里只说明结算中心自己的部分。

账本位于 Sub2Ops 数据目录下的 `settlement/`（镜像为 `/data/settlement/`），首次启动时创建，权限 0700。SQLite、WAL 及 `session.key` 属于持久数据，备份时使用 SQLite backup API，保留同一密钥。单实例运行，不挂载网络文件系统。

## 启用

在 Sub2Ops 的 `.env`（权限 0600）中同时设置 `SOURCE_DATABASE_URL` 与 `PUBLIC_ORIGIN` 后启用：

- 两个都不设置时 Sub2Ops 照常运行，`/settlement/*` 返回 404，App 不显示结算入口。
- 只设置一个时 Sub2Ops 拒绝启动，日志为 `startup_diagnostic resource=settlement error_code=incomplete_config missing=<变量名>`。
- 账本无法打开、账本被占用或源库字段与权限不符时同样拒绝启动，日志为 `startup_diagnostic resource=settlement error_code=start_failed` 及原因，不含连接信息。
- App（macOS 与 Android）的结算操作还需要 `SETTLEMENT_APP_ADMIN_ID`；不设置时只有网页可用。

## 环境变量

| 变量 | 默认值与用途 |
| --- | --- |
| `SOURCE_DATABASE_URL` | 空；专用只读 PostgreSQL 连接，与 `PUBLIC_ORIGIN` 同时设置才启用；须与 `DATABASE_URL` 指向同一个 Sub2API 数据库，两边按账号 ID 对应。 |
| `PUBLIC_ORIGIN` | 空；主站完整来源地址，不包含 `/settlement/`，用于写入 Origin 校验和 Cookie 安全属性。 |
| `SETTLEMENT_APP_ADMIN_ID` | 空；App 结算操作所用的 Sub2API 管理员用户 ID。每次调用都从源库核对该用户仍是启用中的管理员，否则返回 403；审计记在该管理员名下，并在内容中标记 `"via":"app"`。 |
| `SUB2API_VERIFY_URL` | 空；服务端可访问的主站内部地址，用于身份校验和已授权删除。留空时使用 Sub2Ops 的 Sub2API 地址（优先内网校验地址；App 中保存的地址优先于环境变量），启动时读取一次。 |
| `SETTLEMENT_ASSETS` | `frontend/dist`；镜像已设为 `/usr/local/share/sub2ops/settlement`，无需配置。 |
| `SETTLEMENT_ENV` | `production`；只有精确值 `test` 启用隔离测试配置，正式环境不要使用。 |
| `SETTLEMENT_BACKGROUND` | `true`；只有 `false` 关闭定时任务，不取消启动同步或请求触发的处理，也不能替代外部写入开关。 |
| `SETTLEMENT_READ_ONLY` | `false`；只有 `true` 拒绝业务写入并禁用外部写入；认证、同步和启动迁移仍可能写 SQLite，不能理解为文件系统只读。 |
| `SETTLEMENT_EXTERNAL_WRITES` | `true`；只有 `false` 禁用外部删除和提醒；业务只读模式也会强制禁用。 |
| `SETTLEMENT_SSO_PER_MINUTE` / `SETTLEMENT_WRITES_PER_MINUTE` | `30` / `120`；各为 1–100000，分别限制客户端 SSO 与用户写入。 |
| `SETTLEMENT_TRUSTED_PROXIES` | 空；最多 32 个以逗号分隔的明确 IP，不接受 CIDR。 |
| `SETTLEMENT_REMINDERS_ENABLED` | `false`；精确值 `true` 开启提醒，仍受测试、只读及外部写入限制。 |
| `SETTLEMENT_REMINDER_URL` / `SETTLEMENT_REMINDER_SECRET` | 空；开启提醒后须配置 HTTPS Webhook 和 32–1024 字节签名密钥。 |
| `SETTLEMENT_REMINDER_HOUR` | `9`；北京时间 0–23 点，仅在提醒启用时读取。 |

独立部署时的 `DATA_DIR`、`SETTLEMENT_BIND`、`APP_REVISION` 与 `RUST_LOG` 不再生效：账本目录、监听地址与修订号由 Sub2Ops 决定，日志固定输出 INFO。`SETTLEMENT_COMPANION_URL`、`SETTLEMENT_COMPANION_TOKEN` 与 `SUB2OPS_SETTLEMENT_TOKEN` 已移除，可从 `.env` 中删除。

`SOURCE_FIXTURE` 无默认文件，非空时要求 `SETTLEMENT_ENV=test`；`SETTLEMENT_TEST_NOW` 只在该测试环境中接受有效的带时区时间，用于固定测试时钟。这两个变量只用于临时虚构账本，生产 `.env` 不应设置。测试环境还会绕过生产限流并默认关闭监控和外部提醒。

## 数据库与入口

`SOURCE_DATABASE_URL` 使用专用只读角色，仅授予以下字段 SELECT：

- `accounts`: id, name, platform, status, parent_account_id, created_at, deleted_at
- `users`: id, username, role, status, deleted_at
- `usage_logs`: id, account_id, user_id, total_cost, created_at, request_id, upstream_request_id, model, requested_model, upstream_model, upstream_response_model, input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens
- `usage_cleanup_tasks`: id, filters, deleted_rows, finished_at

在主站 TLS server 中加载 `deploy/nginx/settlement.location.conf`，检查并 reload Nginx。通过 Sub2API 管理接口向 `custom_menu_items` 合并添加：

```json
{"id":"settlement-center","label":"结算中心","url":"https://example.invalid/settlement/sso/start","visibility":"user","sort_order":100,"hide_open_button":true,"icon_svg":""}
```

`icon_svg` 使用 `server/settlement/frontend/src/assets/settlement.svg` 的完整内容，与页面页头共用同一原稿。更新时读取当前菜单并仅合并该菜单项的图标。

首跳 Token 换取加密会话，重定向会清除 URL 凭据。所有接口通过 `/api/v1/auth/me` 重新校验上游身份，写请求校验 Origin、CSRF、权限、版本及幂等编号。网页发起的出单后删除复用该管理员会话调用官方管理接口，凭据不进入删除任务、审计或响应；会话失效须重新登录后重试。App 发起（或在 App 中重试）的删除记录来源为 App，由 Sub2Ops 用已保存的管理员 API Key 执行，服务重启后仍走同一路径。源库从不写入；连接不选择凭据、邮箱、API Key 内容或请求正文。


## Sub2API 兼容范围

当前读取契约对照 Sub2API [v0.2.16](https://github.com/Wei-Shaw/sub2api/tree/v0.2.16) 的表结构与官方管理员接口；源库需要包含[迁移 232](https://github.com/Wei-Shaw/sub2api/blob/v0.2.16/backend/migrations/232_add_usage_log_upstream_request_id.sql) 引入的 `upstream_request_id`。测试以隔离 PostgreSQL 表和字段级只读角色验证查询，不等同于对所有 Sub2API 分支的端到端兼容承诺。其他版本或分支应先核对上述字段及类型，再在账本副本上验证。

| 字段类型 | 要求 |
| --- | --- |
| 主键、账号与用户关联 | PostgreSQL `bigint` |
| 金额 | 精确的 `numeric`，不能替换为浮点数 |
| 时间 | 带时区的 `timestamp with time zone` |
| Token 数 | `integer` 或 `bigint` |
| 名称、状态、模型与请求标识 | `text` 或 `character varying` |
| 清理任务过滤条件 | `jsonb` |

读取字段不包含邮箱、凭据、API Key 或请求正文。只读角色应仅有上表所列字段的 SELECT 权限；不得使用数据库所有者或超级用户。账号删除通过官方 HTTP API，不使用源库写权限。

健康检查：`GET /settlement/healthz`。核对 `engine: rust`、版本和提交修订。主站登录模式由 Sub2API 控制，本项目不会自动开放注册或修改登录策略。

## 消费同步

启动时检查源库字段、类型和读取权限，不符时拒绝启动；随后在后台进行一次完整核对。新账本在首次核对完成前 `/settlement/healthz` 返回未就绪；已有账本沿用上次同步的结果，最近一次同步失败时返回未就绪。之后每分钟读取水位线之后的新 ID，同时复核最近 10 分钟的记录；新增但回填为历史时间的请求仍会采集。账号状态保持独立的 5 秒核对。

每 24 小时按账号与 UTC 日期对账，比较笔数、原始金额总和及包含用户、请求标识和 Token 字段的指纹，仅重新读取变化的范围。指纹只决定是否重新扫描，不作为金额或结算摘要。清理任务变化或已知母子归属变更会触发完整核对。对账仍需在源库扫描指纹，不能替代源库索引与容量规划。

水位线、指纹和消费副本在同一次发布事务中更新。同步失败保留上一批有效结果，并显示同步错误；重新启动会完整核对。较老记录的原地修改最迟在每日对账发现，正式预览与结算始终单独复核所选账期。历史消费副本不会随源日志清理而删除。

## 上游实扣来源

上游实扣比例的来源从 Sub2Ops 的 API Key 账号自动发现，不在页面配置，也没有需要设置的变量；规则见[结算规则](rules.md#自动发现上游来源)。

- 读取：启动时和之后每 5 分钟（从每轮开始计时）在进程内读取一次凭据列表，失败时 30 秒起逐次延后重试；每轮同时最多探测 4 个账号。列表包含未删除 API Key 账号的生效地址与密钥（子账号沿用父账号），以及客户端保存的“账户访问令牌”；凭据不写日志，也没有对外接口。读取失败时运行状态的 `upstream_companion.last_error_code` 显示 `database`（Sub2Ops 数据库不可用）或 `quota_config`（保存的访问令牌格式损坏）。只读实例与测试环境不运行发现，已有来源停留在上次的状态。
- 请求：服务需要通过 HTTPS 访问各上游主机（出网 443，含 DNS 解析），只对上游发起 GET 请求。识别时读取 `/api/status` 与 `/v1/sub2api/billing`；new-api 令牌模式读取 `/api/status` 与 `/api/log/self`，密钥模式读取 `/api/status` 与 `/api/log/token`；sub2api 读取 `/v1/sub2api/billing` 与 `/v1/usage`。请求超时 15 秒，不跟随重定向；上游返回 429 或 `Retry-After` 时该账号的所有上游请求（含识别探测）暂停（最长 20 分钟）；`/api/log/token` 的 429 还会暂停整站的 Key 接口请求（没有 `Retry-After` 时 5 分钟）；访问令牌只发往它首次出现时的站点，Sub2Ops 中地址换站点而令牌未换时改用密钥模式（`token_origin_changed`）；单个响应体超过 16 MiB 时放弃本次抓取（错误码 `too_large`）。
- 后台：每个来源各自调度，令牌模式与 sub2api 每 60 秒补抓，密钥模式每 2 分钟（上游对该接口按 IP 每 20 分钟限 20 次，节流从实际发出 `/api/log/token` 起算），sub2api 的每日汇总每 10 分钟读取一次、与实时倍率分别记录错误（运行状态显示为 `daily:<错误码>`）；失败只延长该来源的间隔，同时最多抓取 4 个来源。`SETTLEMENT_BACKGROUND=false` 时不运行后台发现与补抓，但预览与出单前的即时补抓仍会执行；只读实例不运行后台任务。

凭据以会话密钥加密保存在账本中，只在 Sub2Ops 中的值变化时重新加密。轮换会话密钥后旧密钥仍保留在密钥集中，已保存的凭据继续可用；若归档或丢失对应旧密钥，下一次自动发现会用当前密钥重新加密 Sub2Ops 中的凭据，在此之前运行状态可能显示 `credential_unreadable`。

接口无法覆盖的历史区间（例如密钥模式拿不到的较早记录与退款），可在服务停止时导入 new-api 控制台导出的 CSV。该账号须已有自动发现的 `new_api` 来源：先确认运行状态中该账号的 `kind` 为 `new_api`，再停止服务导入：

```sh
docker compose stop sub2api-ops-companion
docker compose run --rm --no-deps -v "$PWD/export.csv:/import/export.csv:ro" sub2api-ops-companion \
  settlement upstream-import --account-id 100 --file /import/export.csv --utc-offset +08:00
docker compose up -d
```

- 导入文件须对容器用户（默认 UID 10001）可读。CSV 使用 UTF-8（可带 BOM），文件不超过 64 MiB，表头须包含 `时间`、`类型`、`模型`、`输入 Token`、`输出 Token`、`缓存读取`、`缓存写入`、`费用`、`请求 ID`；来源有令牌名称过滤（v0.16 时配置）时还须包含 `令牌`，只导入令牌名称与之相同的行，其余行计入忽略数。`时间` 为 `YYYY-MM-DD HH:MM:SS`，按 `--utc-offset`（默认 `+08:00`）换算；`费用` 为美元额度，可带 `$`，最多六位小数。
- 只导入“消耗”与“退款”行；“退款”行的请求 ID 为原请求，金额为退款额。错误、系统、充值等其他类型计数后忽略。输入 Token 记为 `输入 Token − 缓存读取`。有“详情”列时，从消耗行的 `<名称> 调用 <N> 次，调用花费 $<金额>`（`$` 也可为全角 `＄`，可有多段）解析工具调用费；金额须为最多六位小数的普通小数，后面紧接结尾、空白或 `，,；;。、|` 之一，格式不符（如 `$1e-3`）时报该行无效。没有“详情”列时工具费记为未知；导入只补齐未知的工具费，不覆盖接口或之前导入的已知值。
- 任一行无效时整份文件不写入，报错只给出行号与列名。重复导入、与接口抓取重叠的消费和退款只计一次；退款按原请求 ID 与退款时间识别，接口抓到的全精度金额优先于 CSV 的六位小数，导入不会覆盖接口值。导入写入来源当前的抓取代次。
- 覆盖范围默认取文件中最早到最晚的时间，可用 `--covered-from`／`--covered-until` 指定。与已有覆盖重叠或相接时合并；不相接时拒绝导入，需先补齐中间记录。CSV 含退款行，导入范围同时计入带退款的覆盖，之后改用令牌模式时不再重读这段。
- 命令持有账本独占锁，成功后输出一行 JSON 摘要（新增、更新、未变、重复退款、忽略行数、覆盖范围与金额合计），不输出请求 ID。

## 访问与发布安全

SSO 默认每个客户端 IP 每分钟 30 次；业务写入默认每个已验证用户每分钟 120 次，超限返回 `429` 和 `Retry-After: 60`。可分别用 `SETTLEMENT_SSO_PER_MINUTE`、`SETTLEMENT_WRITES_PER_MINUTE` 调整。内存限流表最多保存 10000 个活跃身份，满额时拒绝新的身份请求，过期后释放。

只有回环连接或 `SETTLEMENT_TRUSTED_PROXIES` 中明确列出的代理 IP 可以提供 `X-Real-IP`，不信任任意客户端提交的转发头。Docker 桥接部署时应填入实际 Nginx 连接来源 IP，并确保代理覆盖该头；不配置则按连接来源限流。多个用户共用同一未识别代理时会共享 SSO 限额。

Nginx 配置已关闭结算路径访问日志并设置 `Referrer-Policy: no-referrer`，避免 SSO 查询参数被记录或带往其他页面。

## 运行状态与稽核

管理视图显示最近消费同步、账号核对、全量对账和未完成删除任务数。操作记录支持按类型与北京时间区间筛选、向前分页和 CSV 导出；导出超过十万条时需缩小范围。导出使用 UTF-8 BOM，文字单元格会防护电子表格公式注入，不改变账本中的原记录。只有管理员可以查看和导出。

## 待付款提醒（可选）

默认不发送外部提醒。设置 `SETTLEMENT_REMINDERS_ENABLED=true`、HTTPS 的 `SETTLEMENT_REMINDER_URL` 和至少 32 字节的 `SETTLEMENT_REMINDER_SECRET` 后启用通用 Webhook。URL 和密钥只放在权限 0600 的环境配置中。只读实例或禁用外部写操作的实例不会发送。

`SETTLEMENT_REMINDER_HOUR` 为北京时间的发送小时，默认 9。每天到该小时后，对存在超过 24 小时待付原单的双方按当前净额提醒，每对用户每天最多创建一条记录；净额为零不发送。请求 JSON 只包含事件 ID、时间、付款人与收款人的用户 ID、整数分金额、币种和订单数量，不发送姓名、订单明细或凭据。

接收端应以 `X-Settlement-Event` 去重，并校验 `X-Settlement-Signature: v1=<hex>`：使用共享密钥计算 `HMAC-SHA256(X-Settlement-Timestamp + "." + 原始请求体)`，同时检查时间戳新鲜度。返回任意 2xx 表示接收成功，其他状态与超时按 60、120、240、480 秒退避，最多尝试五次；不跟随重定向。失败与进程中断可能发生在接收端已收到之后，因此投递语义是至少一次，不能把提醒当成付款凭据。每次发送前重核净额摘要，已经支付或账目发生变化的队列项作废，后续日期按最新账目生成。

返回[项目首页](../../README.md)。
