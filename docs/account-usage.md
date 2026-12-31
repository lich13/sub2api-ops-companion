# 账号用量

Sub2Ops 对齐 Sub2API 0.2.11 起的账号用量展示。`/snapshot` 保留今日统计、配置额度及被动快照；`GET /api/desktop/v1/accounts/{id}/usage` 仅返回统一的 `UsageSummary`，不转发完整账号或凭据。账号页前台刷新时读取原生数据并复用上游缓存，查询按钮和“刷新全部用量”可主动刷新。

| 类别 | 来源 |
|---|---|
| 普通 Key、upstream、Bedrock | 今日请求、含缓存 Token、A/U 费用及配置的日、周、总额度 |
| Anthropic OAuth / Setup Token | 被动 5h、7d、Fable 快照；OAuth 主动查询同时读取原生返回的 Sonnet 窗口 |
| OpenAI / Grok | 原有订阅额度、账单及统计窗口；OpenAI OAuth 主动查询使用只读额度接口（见 [OAuth 监控机制](oauth-monitoring.md)）；Key 使用今日统计和配置额度 |
| Gemini | 原生返回的共享、Pro、Flash 日与分钟配额，标明估算 |
| Antigravity | 原生模型配额、重置时间及 AI Credits |
| Kimi / Zhipu / MiniMax | coding 模式的 5h、周、月套餐窗口 |
| Kimi / DeepSeek | 按量模式的余额及原始币种，保留多币种和零余额 |
| Ollama Cloud / OpenCode Go | 原生快照、适用窗口、采集与重置时间、授权状态 |

今日统计按原站 UTC+8 日界计算，Token 包括输入、输出及缓存；A 为 `coalesce(account_stats_cost,total_cost) × account_rate_multiplier`，U 为 `actual_cost`。统计仍属于实际调用账号，原生用量请求保留账号 ID，由原站解析父子账号关系。API Key 余额额外使用下述直连查询。

窗口记录来源、采集时间、重置时间及状态。失败时保留上次成功的数据并标异常；无数据、采集时间缺失、过期和授权失效分别展示，不生成虚假的零用量。余额也保留采集时间和状态。原生接口未提供窗口时，有今日统计的账号仍正常显示统计。

“刷新全部用量”包含 OpenAI、Grok、Anthropic、Gemini、Antigravity 的 OAuth 账号，以及全部 API Key 与 Setup Token 账号。每项结果为 `success`、`partial`（部分窗口失败，或沿用上次的数字）、`failed` 或 `unsupported`（没有可识别的额度接口），附 `error` 与该账号的 `usage`；API Key 按下述站点次数限制查询，名额不足时沿用上次结果。

客户端收到查询回执后立即显示其中的用量，快照追上后再改用快照。重置时间已过而没有新数据的窗口显示“已重置”与空进度条，悬停可看原用量；旧数据显示“N 分钟前／小时前／天前”。

用量记录费用浮层完全使用该条记录字段，无额外接口请求。Token 单价按对应费用除以 Token 数计算，图片 Token 与文本 Token 分开，图片及按次计费使用记录计费模式。费用保留 8 位，每百万 Token 单价保留 4 位；缺失值显示破折号，零 Token 不计算单价。

## API Key 余额（0.1.57）

`UsageSummary.key_quota` 为可选余额对象，包含 `state`（idle / ok / error / unsupported）、`source`、`checked_at`、`success_at`、`key_success_at`、`retry_at`、`next_refresh_at`、`stale`、`error`、`key_status`、`plans`、`subscriptions`、`expires_at`、`expires_at_unix`、`today` 和 `total_usage`。时间戳为 Unix 秒，字符串时间为 ISO 日期。Plan 保留 `name`、`remaining`、`used`、`total`、`unit`、`unlimited` 和 `reset_at`；缺失数字为 null，不转换成零。订阅保留名称、状态、是否生效、到期及各额度窗口。

`checked_at` 为最近一次检查，沿用旧值时也会前进；`success_at` 只在真正读到数据时前进。`key_success_at` 可选，为 New API Key 配额自己的读取时间，早于 `success_at` 时客户端以弱化文字另行显示；旧客户端忽略此字段。

查询移植 lich13-switch 的 Sub2API / New API 协议解析。部署路径前缀保留，自动识别 `/v1/usage` 与 `/api/usage/token/`；New API 的 `/api/status` 决定单位换算，换算规则不足时显示原始额度单位。钱包、账户余额、Key 配额与本地今日费用分别展示，不合并不同币种。套餐、窗口、到期与错误均直接位于用量列，上游统计可折叠。

服务端读取账号的地址与 Key，沿用父账号凭据继承规则；额外账户访问令牌按当前账号隔离，仅用于 New API `/api/user/self`，不会作为模型 API Key 使用；启用结算中心后，它连同生效地址与 Key 也在进程内供结算中心读取上游扣费记录（见 [settlement/deploy.md](settlement/deploy.md#上游实扣来源)）。余额请求直连、严格校验证书、不跟随重定向；不使用账号代理，不调用模型，不改变调度。自动与手动查询复用同一内存缓存及进行中请求，自动查询最多并发三个，手动最多六个，各接口分别遵守 `Retry-After`。失败保留上次成功值，地址、凭据及父账号关系改变后旧结果失效。重启后缓存为空。

New API 默认限制每个 IP 每 20 分钟只能请求 `/api/usage/token/` 与 `/api/log/token` 合计 20 次。额度查询与[结算中心](settlement/deploy.md#上游实扣来源)在进程内按站点（协议、主机、端口）共用一份计数，发出请求前先取名额：

- 任意 20 分钟内合计最多 18 次，其中自动额度查询最多 6 次；手动查询与结算只受 18 次限制。计数只存内存，重启后重新开始。
- 每把 Key 的自动查询间隔为 200 秒 × 该站正在使用的 Key 数。地址与 Key 相同的账号（例如父子账号）只算一把并共用结果；账号删除、更换凭据或不再被客户端查询后不再计入。手动查询跳过此间隔。
- 这两个接口返回 429 时整站暂停：有 `Retry-After` 按其等待，没有则等 5 分钟。`/api/status`、`/api/user/self` 与 `/v1/usage` 的限流不会让整站暂停；`/api/user/self` 查询失败时该账号整体显示错误，本次不再查询 Key。
- 配置了访问令牌的账号，账户余额照刷新间隔更新，不受以上限制。Key 未轮到、名额不足或暂停期间沿用上次的 Key 配额、到期、状态与订阅，不显示错误，也不返回 `retry_at`；没有访问令牌的账号沿用上次整份结果，从未读到过才返回错误，手动也无法查询时附 `retry_at`。
- 手动刷新遇到进行中的自动查询会等它结束；若它没有查询 Key 而站点仍有名额，再补查一次，没有名额立即返回。
- `/api/status` 的换算参数按完整地址保留 6 小时，只保留参数齐全的成功结果。

额度查询的各接口与结算的 `/api/log/token` 遇到 429 时写一行 `upstream rate limited` 日志，只含账号 ID、接口路径与等待秒数。

新增接口前缀均为 `/api/desktop/v1`，使用现有管理员认证：

| 接口 | 请求 / 响应 |
|---|---|
| `GET /config/key-quota` | `{ seconds, revision }`，默认 60 秒 |
| `PUT /config/key-quota` | `{ expected_revision, seconds }`，0 关闭，或整数 10–86400 |
| `GET /accounts/{id}/key-quota-settings` | `{ account_id, has_access_token, revision }`，不返回令牌 |
| `PUT /accounts/{id}/key-quota-settings` | `{ expected_revision, access_token? }`，省略保留，非空替换，空字符串清除 |

修订冲突返回 409，非法输入返回 422。配置由现有 Store 写入数据目录中的 `api-key-quota-config.json`，权限 0600，不改业务数据库。账号页用量工具栏提供自动刷新设置，余额行提供独立令牌入口。快捷面板在账号名下显示简要余额、未知／不可查询或异常状态，悬停查看来源与更新时间；相同账号跨分组复用进行中的查询。账号页或快捷面板的分组页前台可见时查询到期结果；隐藏、离开这些页面或关闭自动刷新后停止自动请求，手动刷新及“刷新全部用量”仍可使用。

余额查询复用服务任务管理器，同账号查询合并，服务停止后不再派发新请求；取消或异常退出会释放等待者、执行槽和运行标记。确认删除账号或成功读取完整账号列表时清理已删除账号的内存样本，保留仍存在账号的样本和持久余额设置。
