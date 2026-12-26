# 结算中心

分摊 Sub2API 账号成本与固定费用、记录线下付款的独立账本。Rust 库与 React 网页（`frontend/`）编入 Sub2Ops 服务端，网页在 `/settlement/` 下通过主站同域登录；管理功能同时提供给 macOS 与 Android 客户端。人民币金额以整数分保存，结算后冻结账目；不接入支付渠道，不扣减 Sub2API 余额。

![使用虚构数据的结算中心演示](../../docs/settlement/assets/demo.jpg)

- [结算规则](../../docs/settlement/rules.md)
- [部署与 Sub2API 字段兼容](../../docs/settlement/deploy.md)
- [升级、迁入与回滚](../../docs/settlement/upgrade.md)
- 独立版本 v0.17.0 及以前的[更新日志](CHANGELOG.md)；0.2.0 起见 [desktop/CHANGELOG.md](../../desktop/CHANGELOG.md)

## 本机演示

演示使用临时账本、三位虚构用户和测试用量，不连接生产数据库，按 Ctrl+C 退出。在仓库根目录执行：

```sh
pnpm --dir server/settlement/frontend install --frozen-lockfile
pnpm --dir server/settlement/frontend build
cd server/settlement
cargo run --locked -p settlement-tools -- demo --netting-fixtures
```

打开命令输出的本机地址。演示与负载工具（`xtask/`）和本 crate 自己的可执行文件只用于开发与测试，不进入镜像。

## 开发与测试

```sh
python scripts/server_test.py --settlement
cargo clippy --locked --manifest-path server/Cargo.toml -p settlement -p settlement-tools --all-targets -- -D warnings
pnpm --dir server/settlement/frontend test
pnpm --dir server/settlement/frontend build
cargo build --locked --manifest-path server/Cargo.toml -p settlement-tools
pnpm --dir server/settlement/frontend test:e2e
```

端到端测试为每个场景启动独立的演示服务与临时账本，只使用回环地址；`--fail-delete-once` 仅供演示上游删除失败。测试与示例只用虚构的用户、账号和请求数据，不得包含生产账本、凭据、会话、请求正文、邮箱或基础设施地址。

## 账务约束

- 金额保持整数分，来源数值保持任意精度；最大余数分摊，相同余数按用户 ID 升序。金额运算不在两套大整数库之间转换：`num-bigint` 与 `num-rational` 使用同一个 `BigInt`，一起升级。
- 保持幂等签名、并发与版本检查、`[start,end)` 窗口和双方对冲的语义。
- 摘要不得依赖编译选项：一律经 `src/json.rs` 的 `dumps`／`digest` 及其 `_typed` 版本计算。改动序列化、摘要或迁移后，用 `verify-digests` 对同一份账本比较改动前后的输出。
- `tests/golden/` 与 `tests/fixtures/` 中的旧账本、会话向量是不可变基准，不改内容；新行为另加测试。
- 迁移只增加兼容字段、辅助表或索引，已发布版本的 SQL 与校验值不变，不重算冻结的历史金额。
