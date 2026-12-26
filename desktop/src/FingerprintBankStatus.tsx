import { useEffectEvent } from "react";
import { useEffect, useRef, useState } from "react";
import { RefreshCw } from "lucide-react";
import { api } from "./bridge";
import { errorMessage } from "./bridgeError";
import { nextAdaptiveDelay } from "./pollBackoff";
import type {
  BankStatusReply,
  BankVersionReply,
  ModelTestJob,
} from "./protocol";
import { fullTime } from "./types";
import "./settings.css";
type BankVersion = BankVersionReply<number | string> & {
  built_at: string;
};
type Bank = Omit<BankStatusReply<number | string>, "version"> & {
  version: BankVersion;
  result?: string;
  checked_at?: number | string;
  synced_at?: number | string;
  cooldown_until?: number;
  error?: string;
};
const errors: Record<string, string> = {
  network: "网络失败",
  timeout: "网络超时",
  "rate-limit": "限流等待",
  cache: "缓存保存失败",
  incompatible: "需要升级应用",
  "invalid-data": "指纹库校验失败",
};
const time = (value?: number | string) =>
  value
    ? fullTime(
        typeof value === "number"
          ? new Date(value * 1000).toISOString()
          : value,
      )
    : "—";
export default function FingerprintBankStatus({
  online,
  taskVersion,
  engine = "modeltrace",
}: {
  online: boolean;
  taskVersion?: NonNullable<ModelTestJob["bank_version"]> | null;
  engine?: string;
}) {
  const path =
    engine === "lm_detector"
      ? "/lm-detector/fingerprint-bank"
      : "/modeltrace/fingerprint-bank";
  const [value, setValue] = useState<Bank | null>(null),
    [busy, setBusy] = useState(false),
    [error, setError] = useState("");
  const generation = useRef(0),
    timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  async function read(current: number, follow = false, step = 0) {
    try {
      const next = await api<Bank>("GET", path);
      if (generation.current !== current) return;
      if (!next?.version) throw new Error("指纹库状态暂不可用");
      setValue(next);
      setError("");
      if (["checking", "syncing"].includes(next.status) || follow)
        timer.current = setTimeout(
          () => void read(current, false, step + 1),
          nextAdaptiveDelay(step),
        );
      else setBusy(false);
    } catch (e) {
      if (generation.current === current) {
        setError(errorMessage(e) || "指纹库读取失败");
        setBusy(false);
      }
    }
  }
  const readOnChange = useEffectEvent(read);
  useEffect(() => {
    const current = ++generation.current;
    if (online) void readOnChange(current);
    return () => {
      generation.current = generation.current + 1;
      clearTimeout(timer.current);
    };
  }, [online, path]);
  async function sync() {
    const current = ++generation.current;
    clearTimeout(timer.current);
    setBusy(true);
    setError("");
    try {
      await api("POST", `${path}/sync`, {});
      if (current === generation.current) await read(current, true);
    } catch (e) {
      if (current === generation.current) {
        setBusy(false);
        setError(errorMessage(e) || "检查失败");
      }
    }
  }
  const checking =
    busy || (!error && ["checking", "syncing"].includes(value?.status ?? ""));
  const result =
    error ||
    (checking
      ? "检查中"
      : value?.error
        ? errors[value.error] ||
          (engine === "lm_detector" ? value.error : "检查失败")
        : value?.result === "updated"
          ? "已更新"
          : value?.result === "up-to-date"
            ? "已是最新"
            : "");
  const compatible = value?.version.compat?.exact === false;
  return (
    <div className="fingerprint-status">
      <div className="fingerprint-status-row">
        <details>
          <summary>
            {engine === "lm_detector"
              ? "LM Detector 检测库"
              : "ModelTrace 指纹库"}{" "}
            {value?.version.revision.slice(0, 8) || "—"}
            {compatible && " · 兼容模式"}
          </summary>
          {value && (
            <dl>
              <dt>来源</dt>
              <dd>
                {(
                  {
                    bundled: "内置库",
                    cache: "有效缓存",
                    remote: "官方远程库",
                  } as Record<string, string>
                )[value.source] || value.source}
              </dd>
              <dt>构建时间</dt>
              <dd>{fullTime(value.version.built_at)}</dd>
              <dt>最近检查</dt>
              <dd>{time(value.checked_at)}</dd>
              <dt>最近更新</dt>
              <dd>{time(value.synced_at)}</dd>
              <dt>下次重试</dt>
              <dd>{time(value.cooldown_until)}</dd>
              <dt>SHA-256</dt>
              <dd>{value.version.sha256}</dd>
              {value.version.compat && (
                <>
                  <dt>评分算法</dt>
                  <dd>
                    {value.version.compat.exact
                      ? "与上游一致"
                      : `兼容模式 · 上游 SDK ${value.version.compat.upstream_sdk ?? "未知"}，本版 SDK ${value.version.compat.sdk}`}
                  </dd>
                </>
              )}
              {taskVersion && (
                <>
                  <dt>本轮使用</dt>
                  <dd>
                    {taskVersion.revision.slice(0, 8)} · 分析器{" "}
                    {taskVersion.analyzer_version}
                    {taskVersion.compat?.exact === false && " · 兼容模式"}
                    <br />
                    {taskVersion.sha256}
                  </dd>
                </>
              )}
            </dl>
          )}
        </details>
        <button
          type="button"
          className="text-button"
          disabled={!online || checking}
          onClick={() => void sync()}
        >
          <RefreshCw size={14} className={checking ? "spin" : ""} />
          检查更新
        </button>
      </div>
      {result && (
        <span
          className={error || value?.error ? "bad-text" : "muted"}
          role="status"
        >
          {result}
        </span>
      )}
      {compatible && (
        <p className="muted">
          检测与报告照常，自动处置暂停；升级服务端后恢复。
        </p>
      )}
    </div>
  );
}
