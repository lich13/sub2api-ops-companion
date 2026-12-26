import Foundation

/// The words a model test's progress, conclusion and evidence are shown in, the same in the test
/// dialog and in the detection log (`TestResult` in Vela's `src/ProviderTesting.tsx`).
public enum ModelTestWording {
    /// What a finished test concluded. A merged class, which only a name with a slash stands for,
    /// cannot be told apart.
    public static func verdict(outcome: String?, predictionName: String?) -> String {
        switch outcome {
        case "degraded", "aggregate_degraded": return "判定降智"
        case "normal": return "未命中降智规则"
        default: return predictionName?.contains("/") == true ? "无法确定" : "无法判定"
        }
    }

    /// Marks beside a conclusion: it rests on a single group, or on a bank read in compatible mode.
    public static func marks(sampleCount: Int?, hasReport: Bool, bankVersion: FingerprintBankVersion?) -> [String] {
        (sampleCount == 1 && hasReport ? ["初步判断"] : []) + (bankVersion?.isCompatible == true ? ["兼容模式"] : [])
    }

    /// What decided the conclusion. `first_group` is only found in older records.
    public static func basis(_ basis: String?, groups: [Int]?) -> String? {
        switch basis {
        case "sample_family": return "第 \((groups ?? []).map(String.init).joined(separator: "、")) 组跨家族"
        case "aggregate": return "汇总"
        case "first_group": return "首组"
        default: return nil
        }
    }

    public static func verdictMode(_ mode: String?, degradedModel: String?) -> String {
        mode == "relaxed" ? "宽松模式 · 目标 \(degradedModel ?? DefaultModelId.legacyDegraded.rawValue)" : "严格模式"
    }

    /// Groups a test was to sample; records from before the count was kept sampled three.
    public static func plannedGroups(_ count: Int?) -> Int { count ?? 3 }

    public static func samples(valid: Int?, planned: Int?) -> String {
        "\(valid ?? 0) / \(plannedGroups(planned)) 组有效"
    }

    public static func sampleCount(_ count: Int) -> String {
        count == 3 ? "3 组 · 汇总判断" : "1 组 · 快速判断"
    }

    /// How a sample, or all of them together, was scored.
    public static func decision(_ decision: String?) -> String? {
        switch decision {
        case "scored": return "已评分"
        case "partial": return "初步排名"
        case "unscorable": return "样本不足"
        case "not_model": return "异常序列"
        default: return nil
        }
    }

    public static func groupStatus(_ status: String) -> String {
        switch status {
        case "queued": return "排队中"
        case "running": return "运行中"
        case "receiving": return "接收中"
        case "analyzing": return "分析中"
        case "retrying": return "等待重试"
        case "completed": return "已完成"
        case "failed": return "失败"
        case "cancelled": return "已停止"
        case "skipped": return "提前结束"
        case "interrupted": return "已中断"
        default: return status
        }
    }

    public static func percent(_ value: Double?) -> String {
        value.map { String(format: "%.2f%%", $0 * 100.0) } ?? "—"
    }

    /// A bank's revision as short as it is shown everywhere.
    public static func bankRevision(_ revision: String?) -> String {
        guard let revision, !revision.isEmpty else { return "—" }
        return String(revision.prefix(7))
    }

    /// The bank a test ran with.
    public static func bankVersion(_ version: FingerprintBankVersion?) -> String {
        bankRevision(version?.revision) + (version?.isCompatible == true ? " · 兼容模式" : "")
    }
}

/// The bank a saved test or report names, of which older records say less.
public struct FingerprintBankVersion: Codable, Sendable, Equatable {
    public var revision: String
    public var sha256: String?
    public var built_at: String?
    public var analyzer_version: String?
    public var compat: BankCompat?

    /// The bank's data was scored upstream by other files than this build's.
    public var isCompatible: Bool { compat?.exact == false }

    enum CodingKeys: String, CodingKey {
        case revision, sha256, built_at, analyzer_version, compat
    }

    public init(revision: String = "", sha256: String? = nil, built_at: String? = nil, analyzer_version: String? = nil, compat: BankCompat? = nil) {
        self.revision = revision
        self.sha256 = sha256
        self.built_at = built_at
        self.analyzer_version = analyzer_version
        self.compat = compat
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        revision = try c.decodeIfPresent(String.self, forKey: .revision) ?? ""
        sha256 = try c.decodeIfPresent(String.self, forKey: .sha256)
        built_at = try c.decodeIfPresent(String.self, forKey: .built_at)
        if try (!c.contains(.analyzer_version) || c.decodeNil(forKey: .analyzer_version)) {
            analyzer_version = nil
        } else if let s = try? c.decode(String.self, forKey: .analyzer_version) {
            analyzer_version = s
        } else {
            analyzer_version = String(try c.decode(Int.self, forKey: .analyzer_version))
        }
        compat = try c.decodeIfPresent(BankCompat.self, forKey: .compat)
    }
}

extension ModelTestGroupStatus: Identifiable {
    public var id: Int { index }
}

extension ModelTestJob: Identifiable {
    public var isTerminal: Bool {
        ["completed", "failed", "cancelled", "interrupted", "needs_confirmation"].contains(status)
    }
}
