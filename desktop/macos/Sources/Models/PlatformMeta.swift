import Foundation

public enum PlatformMeta {
    public static let preferredOrder: [String] = [
        "openai", "grok", "anthropic", "gemini", "antigravity",
        "deepseek", "kimi", "zhipu", "minimax", "opencode_go",
        "typesafe", "command_code", "cline",
    ]

    public static func displayName(_ platform: String) -> String {
        switch platform {
        case "openai": return "OpenAI"
        case "grok": return "Grok"
        case "anthropic": return "Claude"
        case "gemini": return "Gemini"
        case "antigravity": return "Antigravity"
        case "deepseek": return "DeepSeek"
        case "kimi": return "Kimi"
        case "zhipu": return "智谱"
        case "minimax": return "MiniMax"
        case "opencode_go": return "OpenCode"
        case "typesafe": return "TypeSafe / Jev"
        case "command_code": return "Command Code"
        case "cline": return "Cline"
        default: return platform
        }
    }

    public static func priorityName(_ platform: String) -> String {
        switch platform {
        case "openai": return "Codex"
        case "opencode_go": return "OpenCode Go"
        default: return displayName(platform)
        }
    }

    /// `full` spells out API keys, as the priority page does.
    public static func typeLabel(_ type: String, full: Bool = false) -> String {
        switch type {
        case "oauth": return "OAuth"
        case "apikey": return full ? "API Key" : "Key"
        case "setup-token": return "Setup Token"
        case "bedrock": return "Bedrock"
        case "service_account": return "Vertex"
        default: return type
        }
    }

    private static let accountStatusLabels: [String: String] = [
        "active": "正常",
        "error": "异常",
        "disabled": "已停用",
        "inactive": "已停用",
        "paused": "已暂停",
        "expired": "已过期",
        "rate_limited": "限流中",
    ]

    public static func accountStatusLabel(_ status: String?) -> String {
        guard let status, !status.isEmpty else { return "状态未知" }
        return accountStatusLabels[status] ?? status
    }

    public static func sortPlatforms(_ platforms: [String]) -> [String] {
        let unique = Array(Set(platforms))
        return unique.sorted { a, b in
            let ia = preferredOrder.firstIndex(of: a) ?? preferredOrder.count
            let ib = preferredOrder.firstIndex(of: b) ?? preferredOrder.count
            if ia != ib { return ia < ib }
            return a < b
        }
    }
}
