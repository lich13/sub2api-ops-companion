# Sub2Ops 0.1.115

- 服务端新增结算服务（sub2api-settlement）使用的内部只读接口 `GET /api/internal/v1/settlement/upstream-credentials`：按账号 ID 升序列出未删除的 API Key 账号及其生效上游地址与密钥（子账号沿用父账号凭据，空凭据不列出），并附上客户端保存的账户访问令牌，供结算服务按上游实扣金额分摊费用。接口仅在设置 `SUB2OPS_SETTLEMENT_TOKEN`（32–256 位可见 ASCII）后存在，只接受 `Authorization: Bearer` 令牌，响应禁止缓存，不写审计与日志；未设置时返回 404，与 0.1.114 一致。该路径不属于桌面接口，Nginx 片段不转发。
- macOS 与 Android 客户端、桌面接口及数据格式没有变化，客户端仅同步版本号，无需更新。启用接口时在 `/srv/sub2api-ops-companion/.env` 加入 `SUB2OPS_SETTLEMENT_TOKEN` 后部署 Companion，并在结算服务设置同值的 `SETTLEMENT_COMPANION_TOKEN`（详见 `docs/settlement-credentials.md`、`UPGRADING.md`）；回退可直接使用 `rollback-0.1.114`。
