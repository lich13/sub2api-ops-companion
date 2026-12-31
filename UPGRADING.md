# 升级与回退

## 0.3.3 提前重置检测、只读额度查询与配置说明 0.2.34

从 0.3.2 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端。业务数据库结构、账本 schema（12）、状态文件、Nginx 与 `.env` 均不变。

- **版本配合**：旧客户端可以继续连接新服务端，新客户端也可以连接 0.3.2 的服务端。额度查询与提前重置的改进在服务端，升级后即生效。
- **需要 Sub2API 0.2.11 或更新版本**：OpenAI OAuth 的额度查询改用 `GET /api/v1/admin/openai/accounts/{id}/quota`，更早的版本没有这个接口，查询会失败。
- **查询不再改动 Sub2API**：Sub2API 自己后台显示的 OpenAI 用量，只在有请求或测试连接时更新；查询也不会让 5 小时窗口开始计时。
- **提前重置检测不会自动打开**：关闭过的需要在“功能 → 恢复与检测”重新打开。启用 Bark 后，每次检测到都会推送，每个账号的测活结果再推送一次。
- **配置宿主要一起更新**：Sub2API 在后台热更新后，主进程仍是旧程序；新的配置宿主读取实际提供服务的进程，配置页才会显示正确的版本。
- **回退 `rollback-0.3.2` 说明**：状态文件与账本格式未变，停止新版后直接启动旧镜像即可。

## 0.3.2 操作卡顿与额度查询限流

从 0.3.1 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端。业务数据库结构、账本 schema（12）、状态文件、Nginx 与 `.env` 均不变。

- **版本配合**：旧客户端可以继续连接新服务端，额度限流的改进在服务端，升级后即生效；新客户端也可以连接 0.3.1 的服务端。
- **Key 额度更新变慢**：New API 站点每个 IP 每 20 分钟默认只允许 20 次 Key 额度与日志查询，服务端合计最多用 18 次。站点只有一个 Key 时约 3–4 分钟自动更新一次，两个 Key 约 7 分钟；账户余额仍按设置的间隔更新。需要最新 Key 额度时点该账号的刷新。
- **结算与额度查询共用次数**：以 Key 读取上游扣费记录的来源，在同一站点次数用完时会延后，之后自动补上，金额不受影响。
- **回退 `rollback-0.3.1` 说明**：状态文件与账本格式未变，停止新版后直接启动旧镜像即可。

## 0.3.1 卡顿与资源占用优化，清理旧代码

从 0.3.0 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端。业务数据库结构、账本 schema（12）、Nginx 与 `.env` 均不变。

- **版本配合**：旧客户端可以继续连接新服务端。新客户端不再读取 0.1.110 及更早服务端的用量字段，需要 0.1.111 或更新的服务端。
- **仍在使用独立版 sub2api-settlement 的部署**：独立版的迁入文档已移除，先按标签 `desktop-v0.3.0` 的 `docs/settlement/upgrade.md` 完成迁入，再升级。
- **移除的入口**：结算的 `/metrics` 只供独立版监控使用，已删除；环境变量 `SUB2OPS_BIND` 不再读取，监听地址改用 `HOST` 与 `PORT`，或启动参数 `--host`、`--port`。
- **操作记录变小**：账号操作结束 5 分钟后，再有操作执行时会从 `account-operations.json` 去掉结果里的整份账号数据，状态、原因与时间等照常保留。
- **账本自动备份只留一份**：新的升级前备份通过检查后，删除 `data/settlement/backups/` 里更早的 `before-schema-*` 文件。需要长期保留的备份请放到其他目录。0.3.1 没有账本迁移，本次升级不会触发备份或删除。
- **回退 `rollback-0.3.0` 说明**：状态文件与账本格式未变，停止新版后直接启动旧镜像即可。已从操作记录中去掉的账号数据不会恢复，不影响旧版运行。

## 0.3.0 只保留 LM Detector，指纹库改为手动更新，结算按上下文推定归属

从 0.2.0 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端：新客户端读取的指纹库字段旧服务端没有。旧客户端可以继续连接新服务端，其中的 ModelTrace 指纹库状态会读取失败，选择 ModelTrace 发起的检测按 LM Detector 执行。业务数据库结构与 Nginx 不变。

- **移除 ModelTrace**：错误与慢首字触发的检测、恢复验证与用卡验证改用 LM Detector；前两者按平台设置的组数执行，验证固定 1 组。平台设置里保存的检测引擎自动改为 LM Detector，已有检测记录与结论保留、不重判。接口 `/api/desktop/v1/modeltrace/fingerprint-bank` 与 `/sync` 已删除。
- **判定规则统一**：全部触发方式使用同一套[严格判定规则](docs/model-detection.md#严格判定规则)，并在全部组完成后处置，不再凭首组提前处置。OpenAI 账号升级后自动停用的次数可能与之前不同，可先在账号“模型测试”里手动检测核对。
- **指纹库只手动更新**：取消每日自动检查，需要时在指纹库状态处点“一键更新”；新增“恢复内置”。已下载的指纹库损坏时自动改用内置库。
- **兼容模式**：结论照常显示但不触发自动处置；恢复验证与用卡验证在开始前停下，不消耗重置卡。
- **结算的推定归属扩大**：只在上游存在的扣费，除按请求 ID 归属外，新增两种处理（见[规则](docs/settlement/rules.md)）：本地记录晚记 60 秒以内的照常匹配；`gpt-6.3-astra` 的请求按上下文长度恰好接得上某一位用户的对话时，计入这位用户。未结算周期会按新规则重新计算，分摊可能有小幅变化，已生成的旧预览需重新预览；已出单金额不变。
- **Sub2Ops 检测单独列出**：升级后发出的模型测试按上游请求 ID 认出，扣费列为“Sub2Ops 检测（不计入）”。升级前的测试没有留下请求 ID，仍显示在“仅在上游（不计入）”。
- **可清理的旧文件**：确认不再回退后，可删除数据目录下的 `modeltrace-bank-state.json` 与同名 `.lock` 文件，新版本不再读取。
- **回退 `rollback-0.2.0` 说明**：启用了结算中心的，先停止服务，在账本 `data/settlement/settlement.sqlite3` 执行 `DELETE FROM upstream_attempts WHERE user_id=0;` 再启动 0.2.0：0.2.0 不认识 Sub2Ops 检测的记录，会把这些扣费算到用户 #0 名下。其他状态文件格式未变，可直接沿用，平台设置保持 LM Detector。需要回退时先不要删除上述旧文件；已经删除的，0.2.0 启动时会按内置库重新生成。

## 0.2.0 结算中心并入服务端、LM Detector 兼容模式（`567fb2bf` / `lmfpd-0.4.0`）

从 0.1.115 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端。Sub2Ops 自身的状态文件与业务数据库结构不变；结算中心的账本是独立文件，只在启用时使用。

- **没有使用 sub2api-settlement 的部署**：直接升级即可，不设置新变量时没有结算入口，`/settlement/*` 返回 404，其他行为与 0.1.115 相同。以后启用见 [docs/settlement/deploy.md](docs/settlement/deploy.md#启用)。
- **正在运行独立 sub2api-settlement 的部署**：0.2.0 直接接管账本，按标签 `desktop-v0.3.0` 的 `docs/settlement/upgrade.md`“从独立部署迁入”执行：停止独立服务、复制账本与密钥到 `data/settlement/`、合并 `.env`、部署、把 Nginx 的结算上游改为 `18081`。独立服务须先升级到 v0.17.0。两个服务不能同时写同一份账本。
- **移除内部凭据接口**：`GET /api/internal/v1/settlement/upstream-credentials` 与 `SUB2OPS_SETTLEMENT_TOKEN` 已删除，改为进程内读取。升级后独立运行的 sub2api-settlement 无法再自动发现上游来源，已有来源停留在上次状态。
- **新增环境变量**：`SOURCE_DATABASE_URL` 与 `PUBLIC_ORIGIN` 同时设置才启用结算中心，只设置一个时拒绝启动（`startup_diagnostic resource=settlement error_code=incomplete_config`）；`SETTLEMENT_APP_ADMIN_ID` 指定 App 结算操作记在哪位 Sub2API 管理员名下，不设置时只有网页可用。其余变量见 [docs/settlement/deploy.md](docs/settlement/deploy.md#环境变量)。只改 `.env` 时需 `docker compose up -d` 重建容器。
- **账本自动迁移到 schema 12**：首次启动前先把账本备份到 `data/settlement/backups/`，只新增字段与表，不重算已出单金额。未结算周期会按新规则重新计算：本地失败但上游已计费、且能按上游请求 ID 精确对应到用户的扣费，会计入该用户的分摊，已生成的旧预览需重新预览。
- **LM Detector 内置库与兼容模式**：内置参考库与离线 SDK 升级到 `567fb2bf`（`lmfpd-0.4.0`，83 → 89 个模型）。0.1.115 及更早版本在上游更换 SDK 后检查更新会停在“上游 SDK 已变化，请升级服务端”；0.2.0 起只要数据仍可读取就会更新，并标为“兼容模式”，此时检测结果只供参考，不触发自动停用或恢复。启动时自动切换到新内置库并清除旧报错，不再被任务引用的旧版本目录随之删除。
- **回退 `rollback-0.1.115` 说明**：Sub2Ops 自身的状态文件格式未变。回退前先停止服务，把 `lm-detector/state.json` 的 `revision` 改回 `c111a9137e411293d4e1e34f75f2a73fb5c61896` 后再启动。启用过结算中心的，仅在切换后没有新的结算业务写入时可以按同一份迁入说明回退到独立服务；已有新写入时保留 0.2.0 并向前修复。

## 0.1.115 及更早版本（历史摘要）

本节汇总 0.1.115 及更早各版升级说明中至今仍有约束力的事项；逐版完整原文见标签 `desktop-v0.3.0`（0.1.104–0.1.115）与 `desktop-v0.1.111`（更早版本）的 `UPGRADING.md`。

### 升级路径

- **0.1.84 之前的版本（含 0.1.39 的 Python 服务）**：先升级到 0.1.84–0.1.92 中任一版本并正常启动一次，再升级到当前版本。0.1.93 起已移除更早版本的启动迁移以及 `migrate-oauth`、`migrate-desktop` 子命令。
- **0.1.96 及更早版本**：须先拆掉 Nginx `codex-models` 网关片段，再切换服务端容器，最后更新客户端。旧片段 `sub2ops-models-proxy.conf` 的 `error_page` 只拦截 `5xx`、不拦截 `404`，先换容器会让带 `client_version` 的 `/v1/models` 直接收到 `404`。步骤：在旧容器仍运行时确认 `data/group-model-config.json` 无活跃规则；从 `/etc/nginx/sites-enabled/*.conf` 移除 `codex-models*.location.conf` 引用，并移走 `/etc/nginx/conf.d/sub2ops-models-map.conf` 与 `/etc/nginx/snippets/{codex-models.location.conf,codex-models-raw-ip.location.conf,sub2ops-models-proxy.conf}`；执行 `nginx -t && systemctl reload nginx` 并验证；之后再切换容器，并清理 `.env` 中的 `GROUP_MODEL_CONFIG_PATH` 及闲置的 `data/group-model-config.json` / `.lock`。
- **客户端与服务端的先后**：一律先升级 Companion 和配置宿主，再更新 macOS 与 Android 客户端。0.1.99 及更早的客户端无法读取 0.1.100 起的优先级页响应，升级服务端后请同步更新客户端。
- **Android 0.1.108 及更早版本**：应用内更新会误判为已取消，须下载 APK 手动覆盖安装一次，设置与已保存的凭据保留。
- **macOS 0.1.107 及更早版本**：0.1.108 起管理员 API Key 改存 `~/Library/Application Support/com.lich13.sub2ops/credentials.json`（`0600`），不读取旧钥匙串条目，首次切换到各实例时需补输一次。

### 已移除的入口

- **分组“模型配置”**（0.1.97）：`GET /v1/models`、`GET /models`、`GET /backend-api/codex/models` 及 `/api/desktop/v1/model-groups*` 返回 `404`；单账号“模型白名单/映射”、账号模板与 `GET /api/desktop/v1/accounts/{id}/models` 不变。
- **启动参数 `--read-only`、`--check-state`**（0.1.93）：每次正常启动仍执行相同的配置、状态文件和数据库校验。
- **直连账号接口**（0.1.93）：`POST /accounts/{id}/{schedulable,recover-state,priority,test,usage-action}`、`PUT /accounts/{id}/{groups,degradation-mark}`、`DELETE /accounts/{id}`、`PUT /account-templates` 及 `/account-templates/custom` 别名；账号写操作统一经操作队列提交。
- **旧优先级协议**（0.1.93）：不带 `schema=2` 的优先级接口返回 422 `client_upgrade_required`；旧 `account-priority-orders.json` 不再读取，可保留或自行归档，当前使用同目录的 `account-priority-orders-v2.json`。
- **设置项 `oauth_early_probe_batch_size`（`OAUTH_EARLY_PROBE_BATCH_SIZE`）与 `oauth_7d_probe_interval_seconds`**（0.1.93）：已有的值被忽略并原样保留，保存设置时提交这两个键返回 422。
- **上游批量接口回退**（0.1.93）：上游批量接口返回 404／405 时，批量任务以待核对结束，不再改为逐账号执行。
- **Key 调度回退**（0.1.55）：设置、控制器与配置接口已移除，调度与删除不再接受 `detach_managed`。
- **账号评分**（0.1.48）：计算、缓存、快照字段及详情接口已移除，旧接口返回 404。

### 状态文件与数据

- 0.1.83 起的状态不支持直接换回 0.1.82 及更早的镜像或二进制；部署失败时保留当前数据目录并修复，不恢复旧状态快照、不删除扣卡派发记录、不重放结果不明的扣卡请求。
- 已结束的账号操作与模型测试记录各保留最近 1000 条（0.1.112 起），更早的记录在首次写入时裁掉，不可恢复；需要保留的先备份 `account-operations.json` 与 `model-test-results.json`。
- 在线下载的 LM Detector 检测库只保存 `lm-detector/<rev>/unified_bank.compact.json`（0.1.107 起），已有的 `unified_bank.json` 缓存目录继续可读。
- 含秒级预约（0.1.57 起）的操作状态不能由 0.1.56 及更早版本读取。
- 账号保活状态保存在 `KEEPALIVE_CONFIG_PATH`（默认 `/data/keepalive-state.json`，0.1.46 起）；API Key 余额配置保存在数据目录的 `api-key-quota-config.json`（0.1.57 起）。
- 实际写入的状态、配置和审计文件，以及取得的文件锁，权限收敛为 `0600`（0.1.43 起），不继承旧的 `0640/0644`。
- 记录页的“压缩”标记需要 Sub2API 含 migration 231 的 `usage_logs.native_compaction_v2` 列；缺列时该标记显示为否，其余记录照常查看。
- 自动用卡暂停归属（0.1.94 修复）：此前以 `result_reason=ownership_changed` 结束且 `schedulable=false` 的历史账号不会在升级后自动改写，需人工核对并手动恢复调度。

### 运行环境

- macOS 客户端自 0.1.94 起为纯原生 Swift 6 + SwiftUI / AppKit 界面，最低系统版本为 macOS 14.0（Apple Silicon `arm64`）。
- 镜像不含 `curl`（0.1.111 起），容器健康检查使用 `sub2ops-server healthcheck`，宿主机的 `docker-compose.yml` 须同步。
- 外部路径前缀由 Nginx 配置并剥离；`.env` 中遗留的 `BASE_PATH` 被忽略。
- HTTPS Bark 地址不接受非公网字面 IP；公网域名及 HTTP loopback 方式保留。
- 直接运行二进制默认监听 `0.0.0.0:18081`，仅本机访问时显式加 `--host 127.0.0.1`；跨主机数据库连接需启用 TLS、验证服务端证书和主机名。
- 关键后台任务发生 panic 时，服务停止接受和派发新任务，在 60 秒内收尾并以非零状态退出，由容器重启策略恢复；健康检查只读 `/healthz`。
- 同一状态目录只允许一个写服务：升级与回退均先停止旧实例，禁止两个服务同时派发任务。

### 回退到这些版本

部署只保留上一版的回退镜像。确需回退到 0.1.115 及更早版本时，按上述标签的 `UPGRADING.md` 中对应章节处理：LM Detector 的 `lm-detector/state.json` 指针与 ModelTrace 的 `modeltrace-bank-state.json` 在多个版本间有逐版的回退要求，不能直接沿用当前状态启动旧镜像。
