import { useEffect, useRef, useState } from "react";
import { Copy, ExternalLink, Link2, LoaderCircle, X } from "lucide-react";
import { api, command } from "./bridge";
import { errorMessage } from "./bridgeError";
import type { TokenAuthorization, VerifiedAccountReply } from "./protocol";
import { tokenIdentity, type RecordValue } from "./accountCreation";
import { ConfirmDiscardDialog } from "./ConfirmDiscardDialog";
import { useBackAction } from "./mobile";
import {
  isCleanEscape,
  useBackdropDismiss,
  useDialogFocus,
} from "./dialogFocus";
import type { Account } from "./types";
import "./reauthorize-account.css";

type Authorization = TokenAuthorization & {
  proxy_id?: number;
};

function authorizationInput(input: string) {
  const value = input.trim();
  if (
    !/(?:^|[?&])(?:code|state|error)=/.test(value) &&
    !/^https?:/i.test(value)
  )
    return { code: value, state: undefined };
  let params: URLSearchParams;
  try {
    params = /^https?:/i.test(value)
      ? new URL(value).searchParams
      : new URLSearchParams(value.replace(/^\?/, ""));
  } catch {
    throw new Error("回调地址格式无效");
  }
  if (params.has("error")) throw new Error("浏览器授权未完成，请重新授权");
  const code = params.get("code");
  if (
    !code ||
    params.getAll("code").length !== 1 ||
    params.getAll("state").length > 1
  )
    throw new Error("回调地址缺少有效授权码");
  return { code, state: params.get("state") || undefined };
}

const saveErrors = [
  "授权保存被拒绝，请重新生成链接后授权",
  "授权保存结果未确认，请刷新账号核对；未重放请求",
  "授权结果已变化或未确认，请刷新账号核对；未重放请求",
  "仅 OpenAI OAuth 账号支持重新授权，请刷新账号核对",
];

export default function ReauthorizeAccountDialog({
  account,
  online,
  close,
  report,
}: {
  account: Account;
  online: boolean;
  close: () => void;
  report: (message: unknown) => void;
}) {
  const [authorization, setAuthorization] = useState<Authorization | null>(
    null,
  );
  const [code, setCode] = useState(""),
    [busy, setBusy] = useState(false),
    [submitted, setSubmitted] = useState(false);
  const [callbackState, setCallbackState] = useState<string | undefined>();
  const [inputError, setInputError] = useState("");
  const [error, setError] = useState(""),
    [copied, setCopied] = useState(false),
    [confirmDiscard, setConfirmDiscard] = useState(false);
  const alive = useRef(false),
    guard = useRef(false);
  const dialog = useRef<HTMLElement>(null);
  const dirty = !submitted && code.trim().length > 0;
  useDialogFocus(dialog, !confirmDiscard);
  const dismiss = () => {
    if (busy) return;
    if (dirty) setConfirmDiscard(true);
    else close();
  };
  const backdrop = useBackdropDismiss(() => {
    if (!busy && !dirty) close();
  });
  useBackAction(true, () => {
    if (confirmDiscard) setConfirmDiscard(false);
    else dismiss();
  });
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  function normalizeInput(raw: string, previousState?: string) {
    if (!raw.trim()) {
      setCallbackState(undefined);
      setInputError("");
      return null;
    }
    const parsed = authorizationInput(raw);
    const nextState = parsed.state ?? previousState;
    setCode(parsed.code);
    setCallbackState(nextState);
    setInputError("");
    return { code: parsed.code, state: nextState };
  }

  async function generate() {
    if (!online || guard.current) return;
    guard.current = true;
    setBusy(true);
    setError("");
    setCode("");
    setCallbackState(undefined);
    setInputError("");
    setAuthorization(null);
    setSubmitted(false);
    setCopied(false);
    try {
      const settings = await api<{ proxy_id: number | null }>(
        "GET",
        `/accounts/${account.id}/settings`,
      );
      if (!alive.current) return;
      const proxy = settings.proxy_id ? { proxy_id: settings.proxy_id } : {};
      const result = await api<Authorization>(
        "POST",
        "/account-creation/auth/openai/authorize",
        proxy,
      );
      if (alive.current)
        setAuthorization({
          ...result,
          ...proxy,
          state:
            result.state ||
            new URL(result.auth_url).searchParams.get("state") ||
            undefined,
        });
    } catch {
      if (alive.current) setError("无法生成授权链接，请重新尝试");
    } finally {
      guard.current = false;
      if (alive.current) setBusy(false);
    }
  }
  async function open() {
    if (!authorization) return;
    try {
      await command("open_authorization_url", { url: authorization.auth_url });
    } catch {
      if (alive.current) setError("无法打开浏览器，请复制授权链接后打开");
    }
  }
  async function copy() {
    if (!authorization) return;
    try {
      await navigator.clipboard.writeText(authorization.auth_url);
      if (alive.current) setCopied(true);
    } catch {
      if (alive.current) setError("复制失败，请手动复制授权链接");
    }
  }
  async function submit() {
    if (
      !online ||
      guard.current ||
      !authorization ||
      submitted ||
      !code.trim() ||
      inputError
    )
      return;
    let normalized: { code: string; state: string | undefined } | null;
    try {
      normalized = normalizeInput(code, callbackState);
    } catch (failure) {
      setCallbackState(undefined);
      setInputError((failure as Error).message);
      return;
    }
    const value = normalized?.code.trim() ?? "",
      state = normalized?.state || authorization.state;
    if (
      normalized?.state &&
      authorization.state &&
      normalized.state !== authorization.state
    ) {
      setError("回调地址不属于本次授权，请重新粘贴");
      return;
    }
    if (!value) {
      setError("请填写授权码或完整回调地址");
      return;
    }
    guard.current = true;
    setBusy(true);
    setError("");
    setSubmitted(true);
    setCode("");
    let applying = false;
    try {
      const token = await api<RecordValue>(
        "POST",
        "/account-creation/auth/openai/exchange",
        {
          session_id: authorization.session_id,
          code: value,
          ...(state ? { state } : {}),
          ...(authorization.proxy_id
            ? { proxy_id: authorization.proxy_id }
            : {}),
        },
      );
      if (!alive.current) return;
      const identity = tokenIdentity("openai", token);
      if (!identity.credentials.access_token) throw new Error("missing_token");
      applying = true;
      const result = await api<VerifiedAccountReply>(
        "POST",
        `/accounts/${account.id}/apply-oauth-credentials`,
        identity,
      );
      if (!alive.current) return;
      if (!result.verified) throw new Error("unconfirmed");
      report(
        result.status === "active"
          ? `${account.name}：重新授权完成`
          : `${account.name}：授权已保存，账号状态 ${result.status}`,
      );
      void command("refresh").catch(() => {});
      close();
    } catch (failure) {
      const message = errorMessage(failure);
      if (alive.current)
        setError(
          applying
            ? saveErrors.find((text) => message.startsWith(text)) ||
                saveErrors[1]
            : "授权码交换失败，请重新生成链接后授权",
        );
    } finally {
      guard.current = false;
      if (alive.current) {
        setAuthorization(null);
        setBusy(false);
      }
    }
  }
  return (
    <>
      <div
        className="modal-backdrop modal-backdrop--sheet"
        inert={confirmDiscard}
        {...backdrop}
      >
        <section
          ref={dialog}
          className="reauthorize-dialog"
          role="dialog"
          aria-modal="true"
          aria-label="重新授权"
          tabIndex={-1}
          onClick={(e) => e.stopPropagation()}
          onKeyDown={(e) => {
            if (isCleanEscape(e)) {
              e.preventDefault();
              e.stopPropagation();
              if (confirmDiscard) setConfirmDiscard(false);
              else if (!busy && !dirty) close();
            }
          }}
        >
          <header>
            <div className="reauthorize-heading">
              <Link2 size={18} />
              <h2>重新授权</h2>
            </div>
            <button
              className="icon-button"
              aria-label="关闭重新授权"
              disabled={busy}
              onClick={dismiss}
            >
              <X size={18} />
            </button>
          </header>
          <div className="reauthorize-body">
            <div className="reauthorize-account" title={account.name}>
              {account.name}
            </div>
            <button disabled={!online || busy} onClick={() => void generate()}>
              {busy && !submitted ? (
                <LoaderCircle size={16} className="spin" />
              ) : (
                <Link2 size={16} />
              )}
              生成授权链接
            </button>
            {authorization && (
              <>
                <label>
                  授权链接
                  <input
                    readOnly
                    value={authorization.auth_url}
                    autoComplete="off"
                    spellCheck={false}
                  />
                </label>
                <div className="reauthorize-links">
                  <button
                    disabled={!online || busy}
                    onClick={() => void open()}
                  >
                    <ExternalLink size={16} />
                    浏览器授权
                  </button>
                  <button disabled={busy} onClick={() => void copy()}>
                    <Copy size={16} />
                    {copied ? "已复制" : "复制链接"}
                  </button>
                </div>
                <label>
                  授权码或回调地址
                  <textarea
                    value={code}
                    onChange={(e) => {
                      setCode(e.target.value);
                      setCallbackState(undefined);
                      setError("");
                      setInputError("");
                    }}
                    onBlur={() => {
                      try {
                        normalizeInput(code, callbackState);
                      } catch (failure) {
                        setCallbackState(undefined);
                        setInputError((failure as Error).message);
                      }
                    }}
                    disabled={busy || submitted}
                    autoComplete="off"
                    spellCheck={false}
                    rows={3}
                  />
                </label>
              </>
            )}
            {(error || inputError) && (
              <p className="reauthorize-error" role="alert">
                {error || inputError}
              </p>
            )}
          </div>
          <footer>
            <button disabled={busy} onClick={dismiss}>
              取消
            </button>
            <button
              className="primary"
              disabled={
                !online ||
                busy ||
                submitted ||
                !authorization ||
                !code.trim() ||
                !!inputError
              }
              onClick={() => void submit()}
            >
              {busy && submitted ? (
                <LoaderCircle size={16} className="spin" />
              ) : (
                <Link2 size={16} />
              )}
              完成授权
            </button>
          </footer>
        </section>
      </div>
      <ConfirmDiscardDialog
        open={confirmDiscard}
        onCancel={() => setConfirmDiscard(false)}
        onConfirm={close}
      />
    </>
  );
}
