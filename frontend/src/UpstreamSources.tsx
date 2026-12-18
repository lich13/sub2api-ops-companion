import { useEffect, useState } from "react";
import {
  ApiError,
  deleteUpstreamSource,
  errorMessage,
  saveUpstreamSource,
} from "./api";
import { date, ratio } from "./format";
import { Modal, Select } from "./Modal";
import { FormError } from "./ui";
import type { UpstreamKind, UpstreamSource } from "./types";

export type SourceAccount = { id: number; name: string; deleted?: boolean };

const kindNames: Record<string, string> = {
  new_api: "new-api · 上游实扣",
  sub2api_rate: "Sub2API · 倍率估算",
};
const CONFLICT = "上游来源已被修改，列表已刷新，请关闭后重新编辑";
const ORIGIN_CHANGED = "更换上游地址需要重新填写令牌";

function urlOrigin(value: string) {
  try {
    return new URL(value.trim()).origin;
  } catch {
    return "";
  }
}

function accountName(source: UpstreamSource, accounts?: SourceAccount[]) {
  return (
    source.account_name ||
    accounts?.find((a) => a.id === source.account_id)?.name ||
    `账号 #${source.account_id}`
  );
}

function SourceForm({
  source,
  accounts,
  takenIds,
  close,
  onSaved,
  onConflict,
}: {
  source?: UpstreamSource;
  accounts?: SourceAccount[];
  takenIds: Set<number>;
  close: () => void;
  onSaved: (source: UpstreamSource) => void;
  onConflict: () => void;
}) {
  const choices = (accounts || []).filter(
    (a) => !a.deleted && !takenIds.has(a.id),
  );
  const [initial] = useState(() => ({
    accountId: source?.account_id ?? 0,
    kind: source?.kind ?? ("new_api" as UpstreamKind),
    baseUrl: source?.base_url ?? "",
    tokenName: source?.token_name ?? "",
    userId: source?.user_id ?? "",
    enabled: source?.enabled ?? true,
  }));
  const [accountId, setAccountId] = useState(initial.accountId);
  const [kind, setKind] = useState<UpstreamKind>(initial.kind);
  const [baseUrl, setBaseUrl] = useState(initial.baseUrl);
  // The secret lives only in this field's state and is cleared as soon as it is sent.
  const [credential, setCredential] = useState("");
  const [tokenName, setTokenName] = useState(initial.tokenName);
  const [userId, setUserId] = useState(initial.userId);
  const [enabled, setEnabled] = useState(initial.enabled);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const selectedAccount = accountId || choices[0]?.id || 0;
  const kindChanged = !!source && source.kind !== kind;
  // A stored credential must never follow the source to a different scheme/host/port.
  const originChanged =
    !!source?.base_url && urlOrigin(baseUrl) !== urlOrigin(source.base_url);
  const keepsCredential =
    !!source?.has_credential && !kindChanged && !originChanged;
  const needsCredential =
    (kind === "sub2api_rate" && !keepsCredential) ||
    (!!source?.has_credential && (kindChanged || originChanged));
  const credentialHint = !source?.has_credential
    ? ""
    : kindChanged
      ? "类型已变更，请重新填写令牌"
      : originChanged
        ? ORIGIN_CHANGED
        : "";
  const dirty =
    !!credential ||
    accountId !== initial.accountId ||
    kind !== initial.kind ||
    baseUrl !== initial.baseUrl ||
    tokenName !== initial.tokenName ||
    userId !== initial.userId ||
    enabled !== initial.enabled;

  async function submit() {
    if (busy) return;
    if (!source && !selectedAccount) {
      setError("请选择母账号");
      return;
    }
    let url: URL;
    try {
      url = new URL(baseUrl.trim());
    } catch {
      setError("请填写有效的上游地址");
      return;
    }
    if (url.protocol !== "https:") {
      setError("上游地址必须以 https:// 开头");
      return;
    }
    if (url.username || url.password) {
      setError("上游地址不能包含账号或密码");
      return;
    }
    const secret = credential.trim();
    if (needsCredential && !secret) {
      setError(credentialHint || "Sub2API 来源必须填写 sk 密钥");
      return;
    }
    setCredential("");
    setBusy(true);
    setError("");
    const newApi = kind === "new_api";
    try {
      const saved = await saveUpstreamSource(source?.account_id ?? selectedAccount, {
        version: source?.version ?? null,
        kind,
        base_url: baseUrl.trim(),
        ...(secret ? { credential: secret } : {}),
        token_name: newApi && tokenName.trim() ? tokenName.trim() : null,
        user_id: newApi && userId.trim() ? userId.trim() : null,
        enabled,
      });
      onSaved(saved);
      close();
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        setError(CONFLICT);
        onConflict();
      } else {
        setError(errorMessage(e));
      }
      setBusy(false);
    }
  }

  return (
    <Modal
      title={source ? "编辑上游来源" : "新增上游来源"}
      busy={busy}
      dirty={dirty}
      close={() => !busy && close()}
    >
      <div className="form">
        <label>
          母账号
          {source ? (
            <input readOnly value={accountName(source, accounts)} />
          ) : (
            <Select
              value={selectedAccount}
              disabled={busy || !choices.length}
              onChange={(e) => setAccountId(Number(e.target.value))}
            >
              {!choices.length && (
                <option value={0}>
                  {accounts ? "没有可添加的母账号" : "正在加载账号…"}
                </option>
              )}
              {choices.map((a) => (
                <option key={a.id} value={a.id}>
                  {a.name}
                </option>
              ))}
            </Select>
          )}
        </label>
        <label>
          类型
          <Select
            value={kind}
            disabled={busy}
            onChange={(e) => setKind(e.target.value as UpstreamKind)}
          >
            <option value="new_api">new-api（上游实扣）</option>
            <option value="sub2api_rate">sub2api（倍率估算）</option>
          </Select>
        </label>
        <label>
          上游地址
          <input
            type="url"
            inputMode="url"
            placeholder="https://"
            value={baseUrl}
            disabled={busy}
            onChange={(e) => setBaseUrl(e.target.value)}
          />
        </label>
        <label>
          {kind === "new_api" ? "访问令牌" : "sk 密钥"}
          <input
            type="password"
            autoComplete="off"
            placeholder={
              source
                ? keepsCredential
                  ? "已设置，留空不修改"
                  : source.has_credential
                    ? "必填"
                    : "未设置"
                : kind === "sub2api_rate"
                  ? "必填"
                  : "选填"
            }
            value={credential}
            disabled={busy}
            onChange={(e) => setCredential(e.target.value)}
          />
        </label>
        {credentialHint && (
          <p className="field-hint warning-text">{credentialHint}</p>
        )}
        <p className="field-hint">
          {kind === "new_api"
            ? "令牌可不填：不填时不自动抓取，仅供管理员用命令导入 CSV。服务只发只读请求。"
            : "必填，用于读取上游实时倍率。"}
        </p>
        {kind === "new_api" && (
          <>
            <div className="form-columns">
              <label>
                令牌名称（选填）
                <input
                  value={tokenName}
                  disabled={busy}
                  onChange={(e) => setTokenName(e.target.value)}
                />
              </label>
              <label>
                用户 ID（选填）
                <input
                  inputMode="numeric"
                  value={userId}
                  disabled={busy}
                  onChange={(e) => setUserId(e.target.value)}
                />
              </label>
            </div>
            <p className="field-hint">
              令牌名称只抓取该令牌的消费日志；用户 ID 旧版 new-api 需要。
            </p>
          </>
        )}
        <label className="checkline">
          <input
            type="checkbox"
            checked={enabled}
            disabled={busy}
            onChange={(e) => setEnabled(e.target.checked)}
          />
          启用
        </label>
        {!enabled && (
          <p className="field-hint">停用后不再抓取，相关周期按本地消费比例分摊。</p>
        )}
        <div className="modal-footer">
          <FormError error={error} />
          <footer>
            <button
              type="button"
              className="button"
              disabled={busy}
              onClick={close}
            >
              取消
            </button>
            <button
              type="button"
              className="button primary"
              disabled={busy || (!source && !selectedAccount)}
              onClick={() => void submit()}
            >
              {busy ? "保存中…" : "保存"}
            </button>
          </footer>
        </div>
      </div>
    </Modal>
  );
}

function DeleteSource({
  source,
  name,
  close,
  onDeleted,
  onConflict,
}: {
  source: UpstreamSource;
  name: string;
  close: () => void;
  onDeleted: (accountId: number) => void;
  onConflict: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function remove() {
    if (busy || source.version == null) return;
    setBusy(true);
    setError("");
    try {
      await deleteUpstreamSource(source.account_id, source.version);
      onDeleted(source.account_id);
      close();
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        setError(CONFLICT);
        onConflict();
      } else {
        setError(errorMessage(e));
      }
      setBusy(false);
    }
  }
  return (
    <Modal title="删除上游来源" busy={busy} close={() => !busy && close()}>
      <div className="form">
        <p className="confirm-text">
          确定删除「{name}」的上游来源？已抓取的记录保留，相关周期改回本地消费比例。
        </p>
        <div className="modal-footer">
          <FormError error={error} />
          <footer>
            <button
              type="button"
              className="button"
              disabled={busy}
              onClick={close}
            >
              取消
            </button>
            <button
              type="button"
              className="button danger"
              disabled={busy}
              onClick={() => void remove()}
            >
              {busy ? "删除中…" : "确认删除"}
            </button>
          </footer>
        </div>
      </div>
    </Modal>
  );
}

export function UpstreamSources({
  sources,
  accounts,
  loadAccounts,
  onSaved,
  onDeleted,
  onConflict,
}: {
  sources: UpstreamSource[];
  accounts?: SourceAccount[];
  loadAccounts?: () => void;
  onSaved: (source: UpstreamSource) => void;
  onDeleted: (accountId: number) => void;
  onConflict: () => void;
}) {
  const [editing, setEditing] = useState<{ source?: UpstreamSource } | null>(
    null,
  );
  const [deleting, setDeleting] = useState<UpstreamSource | null>(null);
  const takenIds = new Set(sources.map((s) => s.account_id));
  useEffect(() => {
    if (editing && !editing.source && !accounts) loadAccounts?.();
  }, [editing, accounts, loadAccounts]);
  return (
    <div className="upstream-sources" aria-label="上游来源">
      <div className="upstream-sources-head">
        <span>上游来源</span>
        <button
          type="button"
          className="text-button"
          onClick={() => setEditing({})}
        >
          新增来源
        </button>
      </div>
      {!sources.length && <span>尚未配置上游来源</span>}
      {sources.map((s) => (
        <div key={s.account_id}>
          <strong>
            {accountName(s, accounts)} · {kindNames[s.kind] ?? s.kind}
          </strong>
          {s.enabled === false && <span className="is-warning">已停用</span>}
          {s.kind === "new_api" && s.has_credential === false && (
            <span className="is-warning">未设置令牌，仅命令导入</span>
          )}
          {s.base_url && (
            <span>
              地址 <b>{s.base_url}</b>
            </span>
          )}
          <span>
            覆盖{" "}
            <b>
              {s.covered_from
                ? `${date(s.covered_from)} — ${s.covered_until ? date(s.covered_until) : "—"}`
                : "尚未覆盖"}
            </b>
          </span>
          <span>
            最后成功{" "}
            <b>{s.last_success_at ? date(s.last_success_at) : "尚未成功"}</b>
          </span>
          {s.kind === "sub2api_rate" ? (
            <span>
              最新倍率{" "}
              <b>{s.latest_rate != null ? ratio(s.latest_rate) : "—"}</b>
            </span>
          ) : (
            <span>
              最新记录{" "}
              <b>{s.latest_record_at ? date(s.latest_record_at) : "—"}</b>
            </span>
          )}
          {s.last_error_code && (
            <span className="is-warning">
              错误 <b>{s.last_error_code}</b>
              {s.last_attempt_at && `（最后尝试 ${date(s.last_attempt_at)}）`}
            </span>
          )}
          {s.version != null && (
            <span className="row-actions">
              <button
                type="button"
                className="text-button"
                onClick={() => setEditing({ source: s })}
              >
                编辑
              </button>
              <button
                type="button"
                className="text-button danger"
                onClick={() => setDeleting(s)}
              >
                删除
              </button>
            </span>
          )}
        </div>
      ))}
      {editing && (
        <SourceForm
          source={editing.source}
          accounts={accounts}
          takenIds={takenIds}
          close={() => setEditing(null)}
          onSaved={onSaved}
          onConflict={onConflict}
        />
      )}
      {deleting && (
        <DeleteSource
          source={deleting}
          name={accountName(deleting, accounts)}
          close={() => setDeleting(null)}
          onDeleted={onDeleted}
          onConflict={onConflict}
        />
      )}
    </div>
  );
}
