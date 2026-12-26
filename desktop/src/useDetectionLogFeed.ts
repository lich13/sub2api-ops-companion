import type {
  DetectionLog as DetectionLogRecord,
  DetectionLogNotification,
  DetectionLogSummary,
  DetectionReceipt as DetectionReceiptRecord,
} from "./protocol";
import type { WireNull } from "./types";
import { useCursorFeed } from "./useCursorFeed";

type DetectionReceipt = WireNull<
  DetectionReceiptRecord,
  "marked" | "schedule_verified" | "mark_cleared" | "completed_at",
  "basis"
>;
export type DetectionLog = Omit<
  WireNull<DetectionLogRecord, "started_at" | "completed_at">,
  "summary" | "notification"
> & {
  summary: Omit<
    WireNull<
      DetectionLogSummary,
      | "probability"
      | "used_outputs"
      | "first_downgrade"
      | "aggregate_downgrade",
      "first_probability"
    >,
    "bank_version" | "disposition" | "recovery" | "verification" | "restoration"
  > & {
    bank_version?: Partial<
      NonNullable<DetectionLogSummary["bank_version"]>
    > | null;
    disposition: DetectionReceipt | null;
    recovery: DetectionReceipt | null;
    verification?: DetectionReceipt | null;
    restoration?: DetectionReceipt | null;
  };
  notification: WireNull<DetectionLogNotification, "delivered_at"> | null;
};

export function useDetectionLogFeed(
  active: boolean,
  online: boolean,
  connectionKey: string,
) {
  // Preserve server ordering, including timestamps more precise than JS milliseconds.
  return useCursorFeed<DetectionLog, string>({
    active,
    online,
    connectionKey,
    path: (before) =>
      `/detection-logs?limit=50${before === null ? "" : `&before=${encodeURIComponent(before)}`}`,
    keyOf: (item) => item.job_id,
  });
}
