# 升级与回退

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
- **正在运行独立 sub2api-settlement 的部署**：0.2.0 直接接管账本，按[从独立部署迁入](docs/settlement/upgrade.md#从独立部署迁入)执行：停止独立服务、复制账本与密钥到 `data/settlement/`、合并 `.env`、部署、把 Nginx 的结算上游改为 `18081`。独立服务须先升级到 v0.17.0。两个服务不能同时写同一份账本。
- **移除内部凭据接口**：`GET /api/internal/v1/settlement/upstream-credentials` 与 `SUB2OPS_SETTLEMENT_TOKEN` 已删除，改为进程内读取。升级后独立运行的 sub2api-settlement 无法再自动发现上游来源，已有来源停留在上次状态。
- **新增环境变量**：`SOURCE_DATABASE_URL` 与 `PUBLIC_ORIGIN` 同时设置才启用结算中心，只设置一个时拒绝启动（`startup_diagnostic resource=settlement error_code=incomplete_config`）；`SETTLEMENT_APP_ADMIN_ID` 指定 App 结算操作记在哪位 Sub2API 管理员名下，不设置时只有网页可用。其余变量见 [docs/settlement/deploy.md](docs/settlement/deploy.md#环境变量)。只改 `.env` 时需 `docker compose up -d` 重建容器。
- **账本自动迁移到 schema 12**：首次启动前先把账本备份到 `data/settlement/backups/`，只新增字段与表，不重算已出单金额。未结算周期会按新规则重新计算：本地失败但上游已计费、且能按上游请求 ID 精确对应到用户的扣费，会计入该用户的分摊，已生成的旧预览需重新预览。
- **LM Detector 内置库与兼容模式**：内置参考库与离线 SDK 升级到 `567fb2bf`（`lmfpd-0.4.0`，83 → 89 个模型）。0.1.115 及更早版本在上游更换 SDK 后检查更新会停在“上游 SDK 已变化，请升级服务端”；0.2.0 起只要数据仍可读取就会更新，并标为“兼容模式”，此时检测结果只供参考，不触发自动停用或恢复。启动时自动切换到新内置库并清除旧报错，不再被任务引用的旧版本目录随之删除。
- **回退 `rollback-0.1.115` 说明**：Sub2Ops 自身的状态文件格式未变。回退前先停止服务，把 `lm-detector/state.json` 的 `revision` 改回 `c111a9137e411293d4e1e34f75f2a73fb5c61896` 后再启动。启用过结算中心的，仅在切换后没有新的结算业务写入时可以按[迁入说明](docs/settlement/upgrade.md#从独立部署迁入)回退到独立服务；已有新写入时保留 0.2.0 并向前修复。

## 0.1.115 结算服务凭据接口

从 0.1.114 升级时只需更新 Companion，macOS 与 Android 客户端没有变化。沿用现有桌面接口、业务数据库结构及服务端 JSON 状态文件格式，无需数据库迁移或调整 Nginx。

- **新增可选环境变量 `SUB2OPS_SETTLEMENT_TOKEN`**：设置后启用结算服务（sub2api-settlement）使用的内部只读接口 `GET /api/internal/v1/settlement/upstream-credentials`，返回 API Key 账号的生效上游地址、密钥与已保存的账户访问令牌，详见 `docs/settlement-credentials.md`。未设置或留空时接口不存在（404），行为与 0.1.114 相同。值须为 32–256 位可见 ASCII 字符，格式不符时服务拒绝启动，日志为 `startup_diagnostic resource=settlement_token error_code=invalid_format`。
- **部署步骤**：`docker-compose.yml` 经 `env_file: .env` 传入全部变量，无需修改。在 `/srv/sub2api-ops-companion/.env` 加入 `SUB2OPS_SETTLEMENT_TOKEN=<新值>` 后部署（部署脚本会重建容器）；结算服务设置 `SETTLEMENT_COMPANION_URL=http://sub2api-ops-companion:18081` 与同值的 `SETTLEMENT_COMPANION_TOKEN`。只改 `.env` 时需 `docker compose up -d` 重建容器，`restart` 不会读取新值。
- **回退 `rollback-0.1.114` 说明**：状态文件与数据格式未变，可直接回退；0.1.114 忽略 `SUB2OPS_SETTLEMENT_TOKEN`，接口随之返回 404，结算服务届时无法自动取得上游凭据。

## 0.1.112 LM Detector 更新修复（`c111a913` / `lmfpd-0.2.2`）、服务端内存与历史瘦身、双端缺陷修复

从 0.1.111 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端。沿用现有 HTTP 接口、业务数据库结构及服务端 JSON 状态文件格式，无需数据库迁移或调整 Nginx。

- **LM Detector 更新来源与内置库**：上游仓库由 `Ikaleio/lm-detector` 更名为 `Ikaleio/dubias`，0.1.111 及更早版本检查更新会停在“检测库下载失败（HTTP 301）”。0.1.112 改以仓库 ID 访问上游接口，内置成对参考库、检测器与离线 SDK 升级到 `c111a9137e411293d4e1e34f75f2a73fb5c61896`（`lmfpd-0.2.2`，79 → 83 个模型，新增 `ergo-1.0`、`minimax-m4`、`muse-ember-1.1`、`qwen4-35b-a3b`，挑战模板由 5 种语言增至 11 种）。此后上游若再次迁移，检查更新会提示“检测库上游地址已迁移，请升级服务端；当前版本已保留”。
- **启动时自动迁移并清理旧库**：`lm-detector/state.json` 指向旧内置版本（含 `6060f691bd8190b71dbf5300bb80d6233fa82fca`），或指向由旧版 SDK 校验后下载的远程版本（该版本目录的 `manifest.json` 没有 `analyzer_version` 或与内置不同）的，启动时切换到新内置版本并清除旧更新报错；随后删除 `lm-detector/` 下不再被任务引用的旧版本目录，进行中、待核对或可重试的检测任务所绑定的版本保留。
- **升级前排空绑定旧内置版本 `6060f691` 的排队检测任务**：使用旧内置版本（无本地 `lm-detector/6060f691.../` 目录）且尚未开始执行的排队或待重试 LM Detector 任务，在切到 0.1.112 后找不到该目录会无法加载旧检测库。**升级前请先等待现有 LM Detector 排队/运行中任务结束**；升级后仍有任务因此失败的，直接在对应账号重新发起模型测试或等待下一轮自动检测即可。
- **操作与模型测试历史上限**：已结束的账号操作记录与模型测试记录各保留最近 1000 条（原为 10000 条），升级后首次写入时裁掉更早的记录，不可恢复，检测日志页可翻阅的深度随之变短。待处理任务、进行中批次、未结束的重复序列，以及各账号最新一次模型测试、待核对与可重试的测试不受影响；刚结束的批次整批保留，不会在完成时被裁掉部分结果。需要保留更早历史的，升级前备份 `account-operations.json` 与 `model-test-results.json`。
- **运行环境**：镜像新增 `MALLOC_ARENA_MAX=2`，服务每 5 分钟把已释放的堆内存归还系统（仅 glibc）。自行以其他方式运行二进制的可按需设置同一环境变量。
- **客户端读取的字段**：0.1.112 的 Android 客户端只读取 `usage.windows`（0.1.110 起写入）与 `request_type`，连接尚未写入这些字段的旧版服务端时用量窗口为空白、记录类型显示“未知”，请先升级服务端。
- **回退 `rollback-0.1.111` 说明**：状态文件格式未变。0.1.111 不含 `c111a913...`，其更新器也无法访问更名后的上游，回退前请先停止服务，将 `lm-detector/state.json` 的 `revision` 改回 `6060f691bd8190b71dbf5300bb80d6233fa82fca` 后再启动 `rollback-0.1.111`；其他状态文件可直接沿用。已清理的旧版本目录与已裁剪的历史不会恢复。

## 0.1.111 全链路操作提速、资源瘦身与深度减法治理

从 0.1.110 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端。沿用现有业务数据库结构及服务端 JSON 状态文件格式，无需数据库迁移或调整 Nginx。

- **协议能力协商与 `usage_windows` 过渡收口**：`0.1.111` 新增 `GET /api/desktop/v1/accounts/{id}/key-quota` 内存快读路由与操作查询 `wait_ms` 长轮询参数，均由 `GET /api/desktop/v1/capabilities`（`key_quota_fast_read`、`operation_long_poll`）能力位协商；`0.1.111` 客户端连接 `0.1.110` 服务端时自动回退至既有 `/usage` 读取与自适应退避轮询。`0.1.110` 过渡周期保留的 `/snapshot` 账号顶层 `usage_windows` 双写已收口至 `usage.windows`（`0.1.110` 与 `0.1.111` 客户端均读取 `usage.windows`；若仍有 `0.1.109` 及更早客户端在线，请先升级客户端至 `0.1.110+`）。
- **容器健康检查收口**：镜像已移除 `0.1.110` 过渡期保留的 `curl`，统一使用内置 `sub2ops-server healthcheck` 子命令；部署前请确认宿主机 `docker-compose.yml` 已同步为 `["CMD", "/usr/local/bin/sub2ops-server", "healthcheck"]`。
- **回退 `rollback-0.1.110` 说明**：本版未改变任何服务端持久化 JSON 状态文件结构（内置指纹库仅在编译期 Gzip 压缩并在运行期无损还原原始字节与 SHA-256，`api-key-quota-config.json`、`account-operations.json`、`model-test-results.json`、`lm-detector/state.json`、`modeltrace-bank-state.json` 均保持原格式），回退时可直接使用保留的 `rollback-0.1.110` 镜像与现有 `/data` 状态目录启动。

## 0.1.110 LM Detector 同步（`6060f691` / `lmfpd-0.2.1`）、全栈精简与界面重构

从 0.1.109 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端。沿用现有 HTTP 接口、业务数据库结构及核心 JSON 状态格式，无需数据库迁移或调整 Nginx。

- **LM Detector 内置检测库与自动迁移**：内置成对参考库、检测器与离线 SDK 升级到上游 `6060f691bd8190b71dbf5300bb80d6233fa82fca`（`lmfpd-0.2.1`，72 → 79 个模型，新增 `gemini-4-neon`、`hy4`、`hy4-flash`、`glm-5.4`、`swe-2.1`、`qwen4-max`、`step-5`，刷新 5 个既有模型参考集，并在 `score_parsed` 中统一按 `requested_numbers` 截断超长回复）。启动时，`lm-detector/state.json` 指向旧内置版本 `33fb43f26670be0ed7817ab13e5c4c4731ccb76a` 的自动切换至新内置版本 `6060f691...` 并清除此前因上游 SDK 变化产生的 `result=failed` 更新报错；已在线更新到其他远程版本的不覆盖，旧缓存目录与历史结果保留。
- **升级前排空绑定旧 revision `33fb43f2` 的排队检测任务**：使用旧内置版本（无本地 `lm-detector/33fb43f2.../` 目录）且尚未开始执行的排队或待重试 LM Detector 任务，在切到 0.1.110 后若找不到 `33fb43f2...` 目录会无法加载旧检测库。**升级前请先等待现有 LM Detector 排队/运行中任务结束**；若升级后仍有历史任务因缺少 `33fb43f26670be0ed7817ab13e5c4c4731ccb76a` 目录而失败（日志/任务详情中 `resource_revision` 为 `33fb43f2...` 且报错提示检测库不可用），直接在对应账号重新发起模型测试或等待下一轮自动检测即可使用 `6060f691...` 重建新任务。
- **兼容与健康检查两阶段切换**：`0.1.110` 服务端继续在 `/snapshot` 中同时返回 `usage_windows` 与 `usage.windows`，确保服务端先升级期间 `0.1.109` 客户端无损解码；同时新增 `sub2ops-server healthcheck` 子命令并切换 `docker-compose.yml`，并在镜像内保留 `curl` 一个发布周期以保障先用旧 Compose 重建容器的部署流程平滑过渡。
- **回退 `rollback-0.1.109` 说明**：由于 `0.1.109` 未内置 `6060f691...` 且其在线更新器会因 SDK `0.2.1` 差异以 409 拒绝拉取 `6060f691...`，回退前请先停止服务，将 `lm-detector/state.json` 的 `revision` 改回 `33fb43f26670be0ed7817ab13e5c4c4731ccb76a` 后再启动 `rollback-0.1.109`；ModelTrace 指纹库与其他业务状态文件可直接沿用（新建的 `*.lock` 标记兼容旧版空锁）。

## 0.1.109 状态竞态修复、Android 应用内更新修复与稳态写盘优化

从 0.1.108 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端。沿用现有 HTTP 接口、业务数据库结构及服务端 JSON 状态格式，无需数据库迁移或调整 Nginx。

- **Android 应用内更新手动过渡说明**：0.1.109 修复了 Android 应用内更新器在无初始 `watch` 接收方时未写入取消世代序号、导致下载连接建立后被误判为已取消的问题。由于该逻辑位于客户端宿主内部，修复仅对升级至 0.1.109 之后的后续版本在线更新生效；当前运行 **0.1.108**（及 0.1.106–0.1.107）的 Android 设备请下载 `Sub2Ops_0.1.109_arm64-v8a.apk` **手动覆盖安装一次**，应用配置与系统 Keystore 中的实例凭据完整保留。
- **回退 0.1.108 说明**：本版未新增、改名或删除任何服务端持久化 JSON 状态键，回退时可直接使用保留的 `rollback-0.1.108` 镜像与现有 `/data` 状态目录启动，无需处理任何状态文件。

## 0.1.108 macOS 去钥匙串免弹窗凭据存储、全链路性能优化与架构精简

从 0.1.107 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端。沿用现有 HTTP 接口、业务数据库结构及服务端 JSON 状态格式，无需数据库迁移或调整 Nginx。

- **macOS 客户端移除系统钥匙串依赖**：0.1.108 起 macOS 客户端彻底移除 `keyring` / `Security.framework` 钥匙串读写，将各实例管理员 API Key 按规范化 `base_url` 以 `0600` 权限独立原子写入 `~/Library/Application Support/com.lich13.sub2ops/credentials.json`，且**不自动读取旧钥匙串条目**（避免升级后首次启动因本机签名的 `CDHash` 变化再次触发系统钥匙串连环授权弹窗）。升级后 `preferences.json` 中已保存的全部实例备注与地址完整保留；首次切换到某个实例时按预填连接弹窗补输一次 API Key，此后多实例切换、重启及后续版本覆盖重装均永久零钥匙串弹窗。Android 客户端继续沿用现有系统 Keystore 零弹窗加密存储，无需重新输入。
- **回退 0.1.107 说明**：服务端可直接使用保留的 `rollback-0.1.107` 镜像与当前 `/data` 状态目录回退（数据库结构与服务端状态文件格式未变）。若 macOS 客户端回退至 0.1.107，0.1.107 仍读取系统钥匙串（此前保存在钥匙串中的历史条目未被 0.1.108 修改或删除）；在 0.1.108 期间新写入 `credentials.json` 的密钥不会被 0.1.107 读取，留存在应用目录中的 `credentials.json` 亦不影响 0.1.107 启动。

## 0.1.107 服务端资源精简、慢首字增量水位线与双端稳定性修复

从 0.1.106 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端。沿用现有 HTTP 接口、业务数据库结构及 JSON 状态格式，无需数据库迁移或调整 Nginx。

- **LM Detector 在线检测库落盘格式**：0.1.107 在线拉取新的远程检测库版本 `<rev>` 时，验证上游完整文件摘要与 Git blob 后仅将离线判定所需的模型元数据写入 `lm-detector/<rev>/unified_bank.compact.json`（`manifest.json` 额外记录 `compact_sha256`，对外接口与报告中的 `version.files` 继续展示上游原始文件摘要与字节数）；升级前数据目录中已存在的 `lm-detector/<rev>/unified_bank.json` 远程缓存目录继续直接兼容读取，无需重新下载。
- **回退 0.1.106 说明**：若 0.1.107 运行期间未通过在线更新切换到新的 LM Detector 远程版本（仍使用内置版本 `33fb43f26670be0ed7817ab13e5c4c4731ccb76a` 或升级前已有的 `unified_bank.json` 缓存目录），可直接使用保留的 `rollback-0.1.106` 镜像与当前数据回退。若在 0.1.107 运行期间已在线更新至新的远程版本 `<rev>`（目录内为 `unified_bank.compact.json`），0.1.106 只识别完整的 `unified_bank.json`；回退前请先停止服务，将 `lm-detector/state.json` 的 `revision` 改回 `33fb43f26670be0ed7817ab13e5c4c4731ccb76a`（或本地仍保留完整 `unified_bank.json` 的上一缓存版本）并移走 `lm-detector/<rev>` 精简目录，启动 0.1.106 后如需最新远程库可在「模型测试」中点击「检查更新」重新拉取完整文件。ModelTrace 指纹库与其他业务状态文件可直接沿用。

## 0.1.104 Sub2API 0.2.25 同步、协议契约收口与草稿安全修复

从 0.1.103 升级时，先更新 Companion 和配置宿主，再更新 macOS 与 Android 客户端。沿用现有 HTTP 接口（新增 `POST /api/desktop/v1/account-creation/upstream-group` 仅供 0.1.104 客户端创建账号时手动同步上游分组使用）、JSON 状态文件、指纹库与业务数据库结构，无需数据库迁移或调整 Nginx。回退 0.1.103 可直接使用保留的 `rollback-0.1.103` 镜像与当前数据。

## 0.1.103 及更早版本（历史摘要）

本节汇总 0.1.103 及更早各版升级说明中至今仍有约束力的事项；逐版完整原文见标签 `desktop-v0.1.111` 的 `UPGRADING.md`。

### 升级路径

- **0.1.84 之前的版本（含 0.1.39 的 Python 服务）**：先升级到 0.1.84–0.1.92 中任一版本并正常启动一次，再升级到当前版本。0.1.93 起已移除更早版本的启动迁移以及 `migrate-oauth`、`migrate-desktop` 子命令。
- **0.1.96 及更早版本**：须先拆掉 Nginx `codex-models` 网关片段，再切换服务端容器，最后更新客户端。旧片段 `sub2ops-models-proxy.conf` 的 `error_page` 只拦截 `5xx`、不拦截 `404`，先换容器会让带 `client_version` 的 `/v1/models` 直接收到 `404`。步骤：在旧容器仍运行时确认 `data/group-model-config.json` 无活跃规则；从 `/etc/nginx/sites-enabled/*.conf` 移除 `codex-models*.location.conf` 引用，并移走 `/etc/nginx/conf.d/sub2ops-models-map.conf` 与 `/etc/nginx/snippets/{codex-models.location.conf,codex-models-raw-ip.location.conf,sub2ops-models-proxy.conf}`；执行 `nginx -t && systemctl reload nginx` 并验证；之后再切换容器，并清理 `.env` 中的 `GROUP_MODEL_CONFIG_PATH` 及闲置的 `data/group-model-config.json` / `.lock`。
- **客户端与服务端的先后**：一律先升级 Companion 和配置宿主，再更新 macOS 与 Android 客户端。0.1.99 及更早的客户端无法读取 0.1.100 起的优先级页响应，升级服务端后请同步更新客户端。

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
- 含秒级预约（0.1.57 起）的操作状态不能由 0.1.56 及更早版本读取。
- 账号保活状态保存在 `KEEPALIVE_CONFIG_PATH`（默认 `/data/keepalive-state.json`，0.1.46 起）；API Key 余额配置保存在数据目录的 `api-key-quota-config.json`（0.1.57 起）。
- 实际写入的状态、配置和审计文件，以及取得的文件锁，权限收敛为 `0600`（0.1.43 起），不继承旧的 `0640/0644`。
- 记录页的“压缩”标记需要 Sub2API 含 migration 231 的 `usage_logs.native_compaction_v2` 列；缺列时该标记显示为否，其余记录照常查看。
- 自动用卡暂停归属（0.1.94 修复）：此前以 `result_reason=ownership_changed` 结束且 `schedulable=false` 的历史账号不会在升级后自动改写，需人工核对并手动恢复调度。

### 运行环境

- macOS 客户端自 0.1.94 起为纯原生 Swift 6 + SwiftUI / AppKit 界面，最低系统版本为 macOS 14.0（Apple Silicon `arm64`）。
- 外部路径前缀由 Nginx 配置并剥离；`.env` 中遗留的 `BASE_PATH` 被忽略。
- HTTPS Bark 地址不接受非公网字面 IP；公网域名及 HTTP loopback 方式保留。
- 直接运行二进制默认监听 `0.0.0.0:18081`，仅本机访问时显式加 `--host 127.0.0.1`；跨主机数据库连接需启用 TLS、验证服务端证书和主机名。
- 关键后台任务发生 panic 时，服务停止接受和派发新任务，在 60 秒内收尾并以非零状态退出，由容器重启策略恢复；健康检查只读 `/healthz`。
- 同一状态目录只允许一个写服务：升级与回退均先停止旧实例，禁止两个服务同时派发任务。

### 回退到这些版本

部署只保留上一版的回退镜像。确需回退到 0.1.103 及更早版本时，按标签 `desktop-v0.1.111` 的 `UPGRADING.md` 中对应章节处理：LM Detector 的 `lm-detector/state.json` 指针与 ModelTrace 的 `modeltrace-bank-state.json` 在多个版本间有逐版的回退要求，不能直接沿用当前状态启动旧镜像。
