import SwiftUI

/// Matches `DetectionPlatformSettings` in `desktop/src/DetectionPlatformSettings.tsx`: how many groups
/// the scheduled detection of each platform samples.
public struct DetectionPlatformSettingsView: View {
    public let value: JSONValue?
    public let online: Bool
    public let connectionKey: String
    public let onChange: (JSONValue) -> Void

    nonisolated public static let platforms: [(key: String, label: String)] = [
        ("openai", "OpenAI"),
        ("anthropic", "Claude"),
        ("grok", "Grok"),
        ("deepseek", "DeepSeek"),
    ]

    public init(
        value: JSONValue?,
        online: Bool,
        connectionKey: String,
        onChange: @escaping (JSONValue) -> Void
    ) {
        self.value = value
        self.online = online
        self.connectionKey = connectionKey
        self.onChange = onChange
    }

    /// Group count by platform. Whatever else the server's reply says of a platform is for older clients.
    nonisolated static func sampleCounts(_ value: JSONValue?) -> [String: Int] {
        Dictionary(uniqueKeysWithValues: platforms.map { platform, _ in
            let saved = value?.objectValue?[platform]?.objectValue?["sample_count"]?.intValue
            return (platform, saved == 3 ? 3 : 1)
        })
    }

    /// The setting to save after one platform's group count is changed.
    nonisolated static func settings(_ value: JSONValue?, changing platform: String, to count: Int) -> JSONValue {
        var counts = sampleCounts(value)
        counts[platform] = count
        return .object(counts.mapValues { .object(["sample_count": .int(Int64($0))]) })
    }

    public var body: some View {
        let counts = Self.sampleCounts(value)
        VStack(alignment: .leading, spacing: 12) {
            LazyVGrid(columns: [GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12)], spacing: 12) {
                ForEach(Self.platforms, id: \.key) { item in
                    let current = counts[item.key] ?? 1
                    VStack(alignment: .leading, spacing: 8) {
                        Text("\(item.label) 定时检测")
                            .font(DS.fontCompactSemibold)
                            .foregroundStyle(DS.ink)

                        VStack(alignment: .leading, spacing: 4) {
                            Text("采样组数")
                                .font(DS.fontResetTime)
                                .foregroundStyle(DS.muted)
                            LinearSelect(
                                label: ModelTestWording.sampleCount(current),
                                accessibilityTitle: "\(item.label) 定时采样组数",
                                height: 32,
                                expandWidth: true,
                                compactFont: true,
                                entries: [1, 3].map { count in
                                    LinearMenuEntry(
                                        id: "\(count)",
                                        title: ModelTestWording.sampleCount(count),
                                        checked: current == count
                                    ) {
                                        onChange(Self.settings(value, changing: item.key, to: count))
                                    }
                                }
                            )
                        }
                    }
                    .padding(12)
                    .linearSurface(.flat, radius: DS.cornerRadius, background: DS.surfaceSubtle)
                }
            }

            FingerprintBankStatusView(online: online, connectionKey: connectionKey)
        }
    }
}
