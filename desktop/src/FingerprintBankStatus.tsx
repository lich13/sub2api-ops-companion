import { useEffectEvent } from "react";
import { useEffect, useRef, useState } from "react";
import { RefreshCw, RotateCcw } from "lucide-react";
import { api } from "./bridge";
import { errorMessage } from "./bridgeError";
import { inCompatibleMode, shortRevision } from "./modelTestTypes";
import { nextAdaptiveDelay } from "./pollBackoff";
import type { BankModel, BankStatusReply, ModelTestJob } from "./protocol";
import { fullTime, type WireNull } from "./types";
import "./settings.css";

type Bank = WireNull<
  BankStatusReply,
  never,
  "checked_at" | "synced_at" | "result"
>;
const path = "/lm-detector/fingerprint-bank";
const sources: Record<string, string> = { bundled: "内置", remote: "已更新" };
const results: Record<string, string> = {
  updated: "已更新",
  "up-to-date": "已是最新",
  failed: "检查失败",
};
const time = (value?: string | null) => (value ? fullTime(value) : "—");

export default function FingerprintBankStatus({
  online,
  taskVersion,
  onModels,
}: {
  online: boolean;
  taskVersion?: NonNullable<ModelTestJob["bank_version"]> | null;
  onModels?: (models: BankModel[]) => void;
}) {
  const [bank, setBank] = useState<Bank | null>(null),
    [busy, setBusy] = useState<"" | "sync" | "restore">(""),
    [error, setError] = useState("");
  const generation = useRef(0),
    timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  /** Takes over from any request or poll still under way, and follows an update to its end. */
  async function load(action: "" | "sync" | "restore" = "", step = 0) {
    const current = ++generation.current;
    clearTimeout(timer.current);
    setBusy(action);
    setError("");
    try {
      const next = await (action
        ? api<Bank>("POST", `${path}/${action}`, {})
        : api<Bank>("GET", path));
      if (current !== generation.current) return;
      if (!next?.version) throw new Error("指纹库状态暂不可用");
      setBank(next);
      onModels?.(next.models ?? []);
      if (next.status === "syncing")
        timer.current = setTimeout(
          () => void load("", step + 1),
          nextAdaptiveDelay(step),
        );
    } catch (e) {
      if (current === generation.current)
        setError(
          errorMessage(e) || (action ? "指纹库操作失败" : "指纹库读取失败"),
        );
    } finally {
      if (current === generation.current) setBusy("");
    }
  }
  const loadOnChange = useEffectEvent(load);
  useEffect(() => {
    if (online) void loadOnChange();
    return () => {
      generation.current = generation.current + 1;
      clearTimeout(timer.current);
    };
  }, [online]);

  const updating = busy === "sync" || (!error && bank?.status === "syncing");
  const compat = bank?.version.compat;
  const failure = error || (updating ? "" : bank?.error);
  return (
    <section className="fingerprint-status" aria-label="LM Detector 指纹库">
      <div className="fingerprint-status-row">
        <strong>LM Detector 指纹库</strong>
        <div>
          <button
            type="button"
            disabled={
              !online || !!busy || updating || bank?.source !== "remote"
            }
            onClick={() => void load("restore")}
          >
            <RotateCcw size={14} />
            恢复内置
          </button>
          <button
            type="button"
            disabled={!online || !!busy || updating}
            onClick={() => void load("sync")}
          >
            <RefreshCw size={14} className={updating ? "spin" : ""} />
            一键更新
          </button>
        </div>
      </div>
      {bank ? (
        <>
          <dl>
            <dt>来源</dt>
            <dd>{sources[bank.source] ?? "—"}</dd>
            <dt>版本</dt>
            <dd>{shortRevision(bank.version.revision)}</dd>
            <dt>检查时间</dt>
            <dd>{time(bank.checked_at)}</dd>
            <dt>更新结果</dt>
            <dd role="status">
              {updating
                ? "检查中"
                : bank.error
                  ? "检查失败"
                  : (results[bank.result ?? ""] ?? "—")}
            </dd>
            <dt>更新时间</dt>
            <dd>{time(bank.synced_at)}</dd>
            {compat && (
              <>
                <dt>评分算法</dt>
                <dd>
                  {compat.exact
                    ? "与上游一致"
                    : `兼容模式 · 上游 SDK ${compat.upstream_sdk ?? "未知"}，本版 SDK ${compat.sdk}`}
                </dd>
              </>
            )}
            {taskVersion && (
              <>
                <dt>本轮使用</dt>
                <dd>
                  {shortRevision(taskVersion.revision)}
                  {inCompatibleMode(taskVersion) && " · 兼容模式"}
                </dd>
              </>
            )}
          </dl>
          {inCompatibleMode(bank.version) && (
            <p className="muted">
              上游为这份指纹数据评分所用的算法文件或 SDK
              版本与本版不同，或版本无从确认；本版仍可读取并评分：检测与报告照常，结果标注“兼容模式”，自动处置暂停；升级服务端后恢复。
            </p>
          )}
        </>
      ) : (
        !error && (
          <p className="muted" role="status">
            {online ? "正在读取指纹库" : "连接离线，尚未读取指纹库"}
          </p>
        )
      )}
      {failure && (
        <p className="bad-text" role="alert">
          {failure}
          {!bank && (
            <>
              {" "}
              <button
                type="button"
                className="link-button"
                disabled={!online || !!busy}
                onClick={() => void load()}
              >
                重试
              </button>
            </>
          )}
        </p>
      )}
      {!!bank?.models?.length && (
        <details>
          <summary>模型 · {bank.models.length}</summary>
          <div className="fingerprint-models">
            {bank.models.map((model) => (
              <span key={model.id} title={model.id}>
                {model.name}
              </span>
            ))}
          </div>
        </details>
      )}
    </section>
  );
}
