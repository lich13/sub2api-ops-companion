import SwiftUI

/// Matches `ConfigForm(section: "oauth")` in `desktop/src/main.tsx`.
public struct RecoveryDetectionTabView: View {
    @Bindable public var store: AppStore

    /// The server's values with local edits applied; empty until the section has been read.
    @State private var draft: [String: JSONValue]
    @State private var changes: [String: JSONValue] = [:]
    @State private var busy: Bool = false
    @State private var conflict: Bool = false
    @State private var seededRevision: String

    public var isActive: Bool

    public init(store: AppStore, isActive: Bool = true) {
        self.isActive = isActive
        self.store = store
        let loaded = store.config?["oauth"]?.objectValue ?? [:]
        self._draft = State(initialValue: loaded)
        self._seededRevision = State(initialValue: loaded["revision"]?.stringValue ?? "")
    }

    private var serverOAuth: [String: JSONValue] {
        store.config?["oauth"]?.objectValue ?? [:]
    }

    private var serverRevision: String {
        serverOAuth["revision"]?.stringValue ?? ""
    }

    nonisolated static let intMinimums: [String: Int] = [
        "oauth_early_reset_interval_seconds": 2,
        "oauth_usage_refresh_concurrency": 1,
        "oauth_recovery_test_concurrency": 1,
        "connection_test_retry_interval_seconds": 1,
        "connection_test_max_retries": 0,
    ]

    /// Returns `changes` with `key` set, or without it when `value` matches the server's (`SettingsView.tsx` `ConfigForm.set`).
    nonisolated static func applyingChange(
        _ changes: [String: JSONValue],
        key: String,
        value: JSONValue,
        original: JSONValue?
    ) -> [String: JSONValue] {
        var next = changes
        if isUnchanged(key: key, value: value, original: original) {
            next.removeValue(forKey: key)
        } else {
            next[key] = value
        }
        return next
    }

    nonisolated static func isUnchanged(key: String, value: JSONValue, original: JSONValue?) -> Bool {
        if value == original { return true }
        if value == .string(""), original == nil || original == .null { return true }
        if key == "model_detection_platforms" {
            return DetectionPlatformSettingsView.sampleCounts(value) == DetectionPlatformSettingsView.sampleCounts(original)
        }
        if key.hasSuffix("_account_ids"), let next = value.arrayValue, let prev = original?.arrayValue {
            let nextIds = next.compactMap(\.intValue)
            let prevIds = prev.compactMap(\.intValue)
            return nextIds.count == prevIds.count && Set(nextIds).count == prevIds.count && Set(nextIds) == Set(prevIds)
        }
        return false
    }

    /// Changed integer fields below their minimum; they block saving and show a hint instead of being dropped.
    nonisolated static func belowMinimum(_ changes: [String: JSONValue]) -> Set<String> {
        var out = Set<String>()
        for (key, minimum) in intMinimums {
            if let v = changes[key]?.intValue, v < Int64(minimum) {
                out.insert(key)
            }
        }
        return out
    }

    /// Applies one edit to the draft and change set. Turning early reset off locks the interval field, so an
    /// invalid interval edit goes back to the saved value instead of being submitted (the server checks it either way).
    nonisolated static func applyingEdit(
        draft: [String: JSONValue],
        changes: [String: JSONValue],
        key: String,
        value: JSONValue,
        server: [String: JSONValue]
    ) -> (draft: [String: JSONValue], changes: [String: JSONValue]) {
        var draft = draft
        draft[key] = value
        var changes = applyingChange(changes, key: key, value: value, original: server[key])
        let interval = "oauth_early_reset_interval_seconds"
        if key == "oauth_early_reset_enabled", value.boolValue != true, belowMinimum(changes).contains(interval) {
            draft[interval] = server[interval]
            changes.removeValue(forKey: interval)
        }
        return (draft, changes)
    }

    private var invalidKeys: Set<String> {
        Self.belowMinimum(changes)
    }

    nonisolated private static let beijingCalendar: Calendar = {
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = TimeZone(identifier: "Asia/Shanghai")!
        return cal
    }()

    /// `HH:mm` (Beijing) → a date on a fixed day, for the hour-and-minute picker.
    nonisolated static func dailyTestDate(_ hhmm: String) -> Date? {
        let parts = hhmm.split(separator: ":", omittingEmptySubsequences: false)
        guard parts.count == 2,
              let h = Int(parts[0]), let m = Int(parts[1]),
              (0..<24).contains(h), (0..<60).contains(m)
        else { return nil }
        return beijingCalendar.date(from: DateComponents(year: 2000, month: 1, day: 1, hour: h, minute: m))
    }

    nonisolated static func dailyTestTime(_ date: Date) -> String {
        let c = beijingCalendar.dateComponents([.hour, .minute], from: date)
        return String(format: "%02d:%02d", c.hour ?? 0, c.minute ?? 0)
    }

    public var body: some View {
        CardSection(padding: 22) {
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    Text("恢复、测活与模型检测")
                        .font(DS.fontSectionTitle)
                        .foregroundStyle(DS.ink)
                    Spacer()
                    Button {
                        Task { await save() }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: busy ? "hourglass" : "checkmark")
                                .font(DS.iconFont(12, weight: .semibold))
                            Text("保存")
                        }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .primary, compact: true))
                    .disabled(!store.state.online || busy || changes.isEmpty || conflict || serverRevision.isEmpty || !invalidKeys.isEmpty)
                }
                .padding(.bottom, 14)

                Rectangle().fill(DS.line).frame(height: 1)

                if draft.isEmpty {
                    ConfigUnavailableRow(store: store)
                } else {
                    settingsForm
                }

                if conflict {
                    HStack(spacing: 10) {
                        Text("云端配置已变化。")
                            .font(DS.fontCompactMedium)
                            .foregroundStyle(DS.warn)
                        Spacer()
                        Button("放弃本地修改并刷新") {
                            Task {
                                await store.reloadConfig()
                                syncFromServer(force: true)
                            }
                        }
                        .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    }
                    .padding(10)
                    .background(DS.warnBg)
                    .overlay(RoundedRectangle(cornerRadius: DS.cornerRadius).strokeBorder(DS.warn, lineWidth: 1))
                    .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
                    .padding(.top, 12)
                }
            }
        }
        .onAppear { syncFromServer(force: false) }
        .onChange(of: store.connectionKey) { _, _ in
            draft = [:]
            changes = [:]
            conflict = false
            seededRevision = ""
            busy = false
            syncFromServer(force: true)
        }
        .onChange(of: serverRevision) { _, _ in syncFromServer(force: false) }
    }

    private var settingsForm: some View {
        VStack(alignment: .leading, spacing: 0) {
            boolRow(key: "oauth_recovery_monitor_enabled", label: "额度恢复监控")
            boolRow(key: "oauth_early_reset_enabled", label: "提前重置检测")
            intRow(
                key: "oauth_early_reset_interval_seconds",
                label: "检测间隔（秒）",
                min: 2,
                disabled: draft["oauth_early_reset_enabled"]?.boolValue != true
            )
            boolRow(key: "oauth_auto_reset_credit_enabled", label: "7d 100% 且 429 时自动用卡")
            boolRow(key: "oauth_daily_test_enabled", label: "每日定时测活")
            timeRow(key: "oauth_daily_test_time", label: "测活时间（北京时间）")
            intRow(key: "oauth_usage_refresh_concurrency", label: "额度查询并发", min: 1)
            intRow(key: "oauth_recovery_test_concurrency", label: "测活并发", min: 1)
            intRow(key: "connection_test_retry_interval_seconds", label: "连接测试重试间隔（秒）", min: 1)
            intRow(key: "connection_test_max_retries", label: "连接测试最大重试次数", min: 0)

            AccountModelFieldView(
                label: "测活模型",
                value: draft["oauth_recovery_test_model_id"]?.stringValue ?? "",
                accounts: store.accounts,
                online: store.state.online,
                connectionKey: store.connectionKey
            ) { v in
                setField("oauth_recovery_test_model_id", .string(v))
            }
            .padding(.vertical, 12)

            Rectangle().fill(DS.line).frame(height: 1)

            AccountModelFieldView(
                label: "自动检测模型",
                value: draft["model_detection_model_id"]?.stringValue ?? "",
                accounts: store.accounts,
                online: store.state.online,
                connectionKey: store.connectionKey
            ) { v in
                setField("model_detection_model_id", .string(v))
            }
            .padding(.vertical, 12)

            Rectangle().fill(DS.line).frame(height: 1)

            DetectionPlatformSettingsView(
                value: draft["model_detection_platforms"],
                online: store.state.online && isActive,
                connectionKey: store.connectionKey
            ) { nextVal in
                setField("model_detection_platforms", nextVal)
            }
            .padding(.vertical, 14)

            Rectangle().fill(DS.line).frame(height: 1)

            RecoveryAccountsPickerView(
                accounts: store.accounts,
                connectionIds: intArray(draft["oauth_recovery_connection_account_ids"]),
                modelIds: intArray(draft["oauth_recovery_model_account_ids"])
            ) { conn, models in
                setField("oauth_recovery_connection_account_ids", .array(conn.map { .int(Int64($0)) }))
                setField("oauth_recovery_model_account_ids", .array(models.map { .int(Int64($0)) }))
            }
            .padding(.top, 14)
        }
        .disabled(!store.state.online || busy)
    }

    private func syncFromServer(force: Bool) {
        let current = serverOAuth
        guard !current.isEmpty else { return }
        if force || changes.isEmpty {
            draft = current
            changes = [:]
            conflict = false
            seededRevision = serverRevision
        } else if seededRevision != serverRevision {
            conflict = true
        }
    }

    private func setField(_ key: String, _ value: JSONValue) {
        (draft, changes) = Self.applyingEdit(draft: draft, changes: changes, key: key, value: value, server: serverOAuth)
    }

    private func intArray(_ val: JSONValue?) -> [Int] {
        (val?.arrayValue ?? []).compactMap { $0.intValue.map(Int.init) }
    }

    private func boolRow(key: String, label: String) -> some View {
        let isOn = draft[key]?.boolValue ?? false
        return LinearSettingRow(label) {
            LinearSwitch(isOn: isOn, label: label) {
                setField(key, .bool(!isOn))
            }
        }
    }

    private func timeRow(key: String, label: String) -> some View {
        let cur = draft[key]?.stringValue ?? ""
        return LinearSettingRow(label) {
            RecoveryTimePicker(value: cur) { next in
                setField(key, .string(next))
            }
        }
    }

    private func intRow(key: String, label: String, min: Int, disabled: Bool = false) -> some View {
        let curInt = Int(draft[key]?.intValue ?? Int64(min))
        return LinearSettingRow(label, muted: disabled) {
            VStack(alignment: .trailing, spacing: 4) {
                RecoveryIntInput(value: curInt, min: min, disabled: disabled) { parsed in
                    setField(key, .int(Int64(parsed)))
                }
                if invalidKeys.contains(key) {
                    Text("不能小于 \(min)")
                        .font(DS.fontResetTime)
                        .foregroundStyle(DS.bad)
                }
            }
        }
    }

    private func save() async {
        let rev = draft["revision"]?.stringValue ?? serverRevision
        guard store.state.online, !busy, !changes.isEmpty, !conflict, !rev.isEmpty, invalidKeys.isEmpty else { return }
        busy = true
        defer { busy = false }
        do {
            let updated: [String: JSONValue] = try await RustBridge.shared.api(
                "PUT",
                "/config/oauth",
                encodable: ConfigUpdateBody(expected_revision: rev, changes: changes)
            )
            draft = updated
            changes = [:]
            conflict = false
            var nextCfg = store.config ?? [:]
            nextCfg["oauth"] = .object(updated)
            store.config = nextCfg
            seededRevision = serverRevision
            store.showToast("设置已保存")
        } catch {
            store.report(error)
            if (error as? RustBridgeError)?.failure.status == 409 {
                conflict = true
            }
        }
    }
}

/// Hour-and-minute picker in Beijing time; commits `HH:mm` like the web client's time input.
private struct RecoveryTimePicker: View {
    let value: String
    let onCommit: (String) -> Void
    @State private var date: Date

    private static let fallback = RecoveryDetectionTabView.dailyTestDate("00:00") ?? Date(timeIntervalSince1970: 0)

    init(value: String, onCommit: @escaping (String) -> Void) {
        self.value = value
        self.onCommit = onCommit
        self._date = State(initialValue: RecoveryDetectionTabView.dailyTestDate(value) ?? Self.fallback)
    }

    var body: some View {
        DatePicker(selection: $date, displayedComponents: .hourAndMinute) { EmptyView() }
            .labelsHidden()
            .datePickerStyle(.field)
            .environment(\.timeZone, TimeZone(identifier: "Asia/Shanghai")!)
            .environment(\.locale, Locale(identifier: "en_GB"))
            .frame(width: 128, alignment: .trailing)
            .onChange(of: value) { _, next in
                if let parsed = RecoveryDetectionTabView.dailyTestDate(next),
                   RecoveryDetectionTabView.dailyTestTime(date) != next
                {
                    date = parsed
                }
            }
            .onChange(of: date) { _, next in
                let formatted = RecoveryDetectionTabView.dailyTestTime(next)
                if formatted != value { onCommit(formatted) }
            }
    }
}

private struct RecoveryIntInput: View {
    let value: Int
    let min: Int
    let disabled: Bool
    let onCommit: (Int) -> Void
    @State private var text: String

    init(value: Int, min: Int, disabled: Bool, onCommit: @escaping (Int) -> Void) {
        self.value = value
        self.min = min
        self.disabled = disabled
        self.onCommit = onCommit
        self._text = State(initialValue: "\(value)")
    }

    var body: some View {
        LinearTextField(
            text: $text,
            prompt: "\(min)",
            height: DS.controlHeight,
            disabled: disabled
        )
        .frame(width: 128)
        .linearDisabledOpacity(disabled ? 0.6 : 1.0)
        .onChange(of: value) { _, next in
            let formatted = "\(next)"
            if Int(text.trimmingCharacters(in: .whitespaces)) != next {
                text = formatted
            }
        }
        .onChange(of: text) { _, raw in
            // Values below the minimum are committed so the form can flag them and block saving.
            if let parsed = Int(raw.trimmingCharacters(in: .whitespaces)), parsed != value {
                onCommit(parsed)
            }
        }
    }
}
