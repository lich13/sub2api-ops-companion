import { DefaultModelId, type BankCompat } from "./protocol";
import type {
  ModelFingerprintCandidateScore,
  ModelFingerprintReport,
  ModelTestClassification,
  ModelTestGroupStatus,
  ModelTestJob,
  ModelTestTokenizer,
  ModelTestTokenizerReport,
} from "./protocol";
import type { WireNull, WireReq } from "./types";

export const supportsModelDetection = (account: {
  platform: string;
  type: string;
}) =>
  (account.platform === "openai" &&
    ["oauth", "apikey"].includes(account.type)) ||
  (account.type === "apikey" &&
    ["anthropic", "grok", "deepseek"].includes(account.platform));

export type VerdictMode = NonNullable<ModelTestJob["verdict_mode"]>;
export type ModelTestPreference = { sample_count: 1 | 3 };
export const sampleCounts = [
  { value: 1, label: "1 组 · 快速判断" },
  { value: 3, label: "3 组 · 汇总判断" },
] as const;

/** Jobs from before the number of groups could be chosen name none, and took three. */
export const plannedGroups = (value?: number | null) => value ?? 3;
/** A merged class is one the bank cannot tell apart, and shows as "A / B". */
export const verdictName = (
  outcome?: string | null,
  report?: { merged_class?: boolean; prediction_name?: string } | null,
) =>
  outcome === "degraded"
    ? "判定降智"
    : outcome === "normal"
      ? "未命中降智规则"
      : report?.merged_class || report?.prediction_name?.includes("/")
        ? "无法确定"
        : "无法判定";
export const verdictTone = (outcome?: string | null) =>
  outcome === "degraded" ? "bad" : outcome === "normal" ? "good" : "warning";
/** `first_group` appears only in records of earlier versions. */
export const basisName = (
  basis?: string | null,
  groupIndexes?: number[] | null,
) =>
  basis === "sample_family"
    ? `第 ${(groupIndexes ?? []).join("、")} 组跨家族`
    : basis === "aggregate"
      ? "汇总"
      : basis === "first_group"
        ? "首组"
        : "";
export const verdictModeName = (value: {
  verdict_mode?: string;
  degraded_model_id?: string;
}) =>
  value.verdict_mode === "relaxed"
    ? `宽松模式 · 目标 ${value.degraded_model_id || DefaultModelId.LegacyDegraded}`
    : "严格模式";
export const decisionNames: Record<string, string> = {
  scored: "已评分",
  partial: "初步排名",
  unscorable: "样本不足",
  not_model: "异常序列",
};
export const shortRevision = (revision?: string | null) =>
  revision?.slice(0, 7) || "—";
/** Whether a bank was read with other scoring files than upstream's. */
export const inCompatibleMode = (version?: { compat?: BankCompat } | null) =>
  version?.compat?.exact === false;

export type FingerprintReport = Omit<
  WireNull<ModelFingerprintReport, never, "probability" | "ranking_score">,
  "results" | "bank_version"
> & {
  results?: WireNull<
    WireReq<ModelFingerprintCandidateScore, "display_name">,
    never,
    "score" | "probability"
  >[];
};
export type ModelTestResult = Omit<
  WireReq<
    ModelTestJob,
    | "account_id"
    | "account_name"
    | "requested_model"
    | "forwarded_model"
    | "returned_models"
    | "completed_groups"
    | "valid_groups"
    | "attempts"
    | "duration_ms"
  >,
  "groups" | "report" | "classification" | "tokenizer"
> & {
  groups?: (Omit<
    WireNull<
      WireReq<ModelTestGroupStatus, "attempts">,
      "ttft_ms" | "duration_ms"
    >,
    "report"
  > & {
    report?: FingerprintReport;
  })[];
  classification?: WireReq<
    ModelTestClassification,
    "reason" | "basis" | "group_indexes"
  >;
  tokenizer?: Omit<ModelTestTokenizer, "report"> & {
    report?: WireNull<ModelTestTokenizerReport, never, "claim"> | null;
  };
  report?: FingerprintReport | null;
};
