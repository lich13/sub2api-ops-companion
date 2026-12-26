import { sampleCounts, type ModelTestPreference } from "./modelTestTypes";
import { platformLabel } from "./types";

const platforms = ["openai", "anthropic", "grok", "deepseek"] as const;
export default function DetectionPlatformSettings({
  value,
  set,
}: {
  value: unknown;
  set: (value: unknown) => void;
}) {
  const saved = (value ?? {}) as Record<string, ModelTestPreference>;
  return (
    <>
      {platforms.map((platform) => {
        const label = platformLabel(platform);
        return (
          <div className="detection-platform-settings" key={platform}>
            <strong>{label} 定时检测</strong>
            <label>
              采样组数
              <select
                aria-label={`${label} 定时采样组数`}
                value={saved[platform]?.sample_count ?? 1}
                onChange={(e) =>
                  set({
                    ...saved,
                    [platform]: { sample_count: Number(e.target.value) },
                  })
                }
              >
                {sampleCounts.map((option) => (
                  <option key={option.value} value={option.value}>
                    {option.label}
                  </option>
                ))}
              </select>
            </label>
          </div>
        );
      })}
    </>
  );
}
