# 升级与回滚

账本为 Sub2Ops 数据目录内的 `settlement/settlement.sqlite3`，与同目录的 `session.key`（及存在时的 `session.keys.json`、`session.keys.pending.json`）配套使用。迁移只增加辅助表、索引或兼容字段，不重算已出单金额。升级 Sub2Ops 时账本随服务启动自动迁移；从独立部署的 sub2api-settlement 迁入见[下文](#从独立部署迁入)。不要并行运行两个写入同一账本的服务。

## 备份与迁移检查

在线备份使用 SQLite backup API，包含已提交的 WAL 内容；不会把数据库文件直接复制为不完整的快照。先创建权限受限的备份目录，再执行：

```sh
docker compose exec sub2api-ops-companion sub2ops-server settlement backup --output /data/manual-backup.sqlite3
docker compose run --rm --no-deps sub2api-ops-companion settlement migrate --check
docker compose exec sub2api-ops-companion sub2ops-server settlement verify-digests /data/manual-backup.sqlite3
```

备份写入新的文件，完成完整性与外键检查后才原子发布，已有目标不会覆盖，文件权限为 0600。`migrate --check` 只读检查账本完整性、已应用版本及校验值，输出待执行迁移；不连接源库、不创建账本或会话密钥。实际迁移可通过 `migrate` 命令或服务启动执行。`verify-digests` 只读重算账本中能由账本自身重现的全部摘要，逐行输出结果，不取锁、不改文件；有不一致时最后一行的 `failed` 不为 0 且退出码为 1，两个版本对同一份账本的输出可以直接用 `diff` 比较。账本须与程序的 schema 版本一致。

首次使用版本化迁移或有新迁移时，服务在任何 schema 写入前自动备份到 `data/settlement/backups/`。备份失败、账本完整性异常、未知迁移版本或校验值不符都会停止迁移。迁移及其版本记录在同一事务提交。服务不会自行删除自动备份，部署收尾必须按下述规则处理，不能无限累积。

同一 schema 的兼容版本回滚时，先切回上一个 Rust 版本镜像，保留当前数据库和密钥。跨 schema 回滚须先核对版本兼容性；仅在确认切换后没有新的业务写入时，才能恢复升级前备份，避免丢失新订单或付款记录。同步中断会在下次完整核对时恢复；未完成的外部删除先核验账号状态，不直接重发删除请求。

## 从独立部署迁入

sub2api-settlement v0.17.0 是最后一个独立版本，Sub2Ops 0.2.0 起由 Sub2Ops 服务端直接运行结算中心。账本、密钥与页面地址 `/settlement/` 不变，成员无需重新配置。独立服务须先升级到 v0.17.0；更早版本的升级说明见 sub2api-settlement 仓库标签 `v0.17.0` 的 `docs/upgrade.md`。

以下以 Sub2Ops 部署在 `/srv/sub2api-ops-companion`、独立结算在 `/srv/sub2api-settlement` 为例，切换期间结算页面有数分钟不可用。

1. **演练**：用独立服务的 `backup` 命令取一份一致性备份，在隔离目录用新镜像依次执行 `settlement migrate --check`、`settlement migrate` 与 `settlement verify-digests <账本>`；最后一行应为 `summary all failed=0`。用完删除备份。
2. **停止独立服务**：`docker compose stop settlement`，等它正常退出，此后不再接受结算写入。独立服务的容器与数据目录先保留。
3. **复制账本与密钥**：把独立服务 `data/` 中的 `settlement.sqlite3`（及存在时的 `-wal`）、`session.key`、存在时的 `session.keys.json` 与 `session.keys.pending.json` 复制到 `/srv/sub2api-ops-companion/data/settlement/`。目录权限 0700、文件 0600，所有者为 Sub2Ops 容器用户（默认 10001:10001）；`settlement.lock` 与旧的 `backups/` 不必复制。
4. **合并配置**：把独立服务 `.env` 中的 `SOURCE_DATABASE_URL`、`PUBLIC_ORIGIN`、`SUB2API_VERIFY_URL`、`SETTLEMENT_TRUSTED_PROXIES` 以及改过默认值的限流与提醒变量加入 Sub2Ops 的 `.env`，另设 `SETTLEMENT_APP_ADMIN_ID`；删除 `SUB2OPS_SETTLEMENT_TOKEN`。不再使用的变量见[部署](deploy.md#环境变量)。
5. **部署 Sub2Ops** 并直连 `127.0.0.1:18081` 核对：`/settlement/healthz` 正常、页面与静态资源可读、日志没有 `resource=settlement` 的启动错误。首次启动会先备份账本再迁移到 schema 12。
6. **切换 Nginx**：把结算 location 的上游由 `18082` 改为 `18081`（见 `deploy/nginx/settlement.location.conf`），`nginx -t` 后 reload；再核对登录、周期、订单与上游来源。

回退只适用于切换后没有新的结算业务写入（出单、付款、周期与费用修改、账单导入等）时：停止新版 Sub2Ops，还原其 `.env` 与上一版镜像并启动，启动独立服务，Nginx 改回 `18082`。schema 12 的账本不能由 v0.17.0 打开，回退使用独立服务原目录里的账本。切换后已有新写入时保留当前账本并向前修复。两套账本任何时候都不能同时写入。

## 升级完成后的清理

升级备份只服务本次切换，不代替日常灾备。部署结束前完成以下检查和清理：

1. 核对运行版本、提交、健康状态、迁移版本与待执行项，以及升级前后财务记录和会话密钥；备份清理不以执行出单、付款或其他生产写操作作为验收条件。
2. 无新迁移、切换检查通过且没有恢复中的故障时，在同轮删除已失效的 `.rollback-*` 目录及其账本、密钥、配置副本和旧镜像 tar，并删除已不再使用的 schema 备份及隔离验证账本。不能只删除可见文件而留下隐藏副本。
3. 真正发生迁移或尚需排障时，只暂留仍需使用的一套恢复材料，说明保留原因、实际大小和清理条件。恢复核对完成后删除；不要因版本升级连续保留多套相同用途的备份。用户自行安排的日常备份遵循其独立保留策略，不在此清理范围内。
4. 旧镜像优先从已核验的 Release 或镜像仓库按提交、标签和摘要恢复；只有离线回滚确有需要才导出 tar，切换完成后清理。不要同时长期保留可重新获取的镜像包与重复导出的镜像 tar。
5. 删除前逐个核对真实路径、归属和活动挂载。只删除已确认的精确文件，目录为空后再移除目录；不使用递归强删、通配符或 Docker 全局 prune。保护当前账本、WAL、会话密钥、运行配置及正式发布产物。
6. 清理后复核服务健康，记录已删除备份的实际分配字节；磁盘可用空间会受到其他写入影响，应另行报告。清理本身不停止服务，不再创建一套“清理前备份”。

这些是部署操作的必做步骤，不是服务内置的定时删除任务。只读迁移检查不会创建新的备份；迁移失败时必须保留恢复材料，不能把清理作为强行启动的手段。

## 历史归档

独立仓库 sub2api-settlement 的提交历史已随代码并入 `server/settlement/`，其发布说明保存在 `server/settlement/CHANGELOG.md`，不再更新；0.2.0 起的变化记入 `desktop/CHANGELOG.md`。固定测试向量继续保留。以后的 schema 调整只增加辅助表、索引或兼容字段，不能重写历史订单、金额或快照。

回滚前先停止新版本，保存当前账本和密钥，记录最后一次业务写入时间。读取失败或版本不兼容时保留现状排查，不以覆盖账本作为默认修复。

## 会话密钥轮换

先停止服务并备份账本、`session.key`、存在时的 `session.keys.json` 与 `session.keys.pending.json`，再运行：

```sh
docker compose run --rm --no-deps sub2api-ops-companion settlement rotate-session-key --id rotation-01
docker compose up -d
```

每次使用新的密钥 ID。命令持有账本独占锁，在事务中重新加密会话；Cookie、CSRF、用户和有效期保持原值。`session.key` 始终保存当前密钥，旧密钥保留在权限 0600 的密钥集中，供已有会话兼容读取。密钥最多保留 32 个，达到上限时需要先审查和归档，不自动丢弃旧密钥。

中断时保留待完成文件；下次启动会根据其中的新旧密钥完成轮换。不要单独删除该文件或混用不同备份的数据库、密钥。若必须立即切回不支持密钥集的旧 Rust 镜像，应先让当前版本完成恢复，使所有会话均可由 `session.key` 解密。无法解密时启动会明确失败，账目不会被修改。

返回[项目首页](../../README.md)。
