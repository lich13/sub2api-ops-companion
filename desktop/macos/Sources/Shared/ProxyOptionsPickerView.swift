import SwiftUI

public typealias ProxyOptionItem = ProxyChoiceReply

extension ProxyChoiceReply: Identifiable {
    public var protocolName: String { self.protocol }

    public var addressSummary: String {
        protocolName.isEmpty ? "SOCKS5" : protocolName.uppercased()
    }
}

public struct ProxyOptionsPickerView: View {
    @Binding public var selectedProxyId: Int?
    public let online: Bool
    public let connectionKey: String
    public var hasSelection: Bool = true
    public var preloadedProxies: [ProxyOptionItem]? = nil
    public var preloadedError: String = ""
    public var onSelect: ((Int?) -> Void)? = nil

    @State private var proxies: [ProxyOptionItem] = []
    @State private var query: String = ""
    @State private var loading: Bool = false
    @State private var loadError: String = ""
    @State private var testingIds: Set<Int> = []
    @State private var qualityIds: Set<Int> = []
    @State private var testResults: [Int: ProxyTestReply] = [:]
    @State private var qualityResults: [Int: ProxyQualityReply] = [:]
    @State private var diagErrors: [Int: String] = [:]
    @State private var lastConnectionKey: String = ""
    @State private var hoveredDirect: Bool = false
    @State private var hoveredProxyId: Int? = nil

    public init(
        selectedProxyId: Binding<Int?>,
        online: Bool,
        connectionKey: String,
        hasSelection: Bool = true,
        preloadedProxies: [ProxyOptionItem]? = nil,
        preloadedError: String = "",
        onSelect: ((Int?) -> Void)? = nil
    ) {
        self._selectedProxyId = selectedProxyId
        self.online = online
        self.connectionKey = connectionKey
        self.hasSelection = hasSelection
        self.preloadedProxies = preloadedProxies
        self.preloadedError = preloadedError
        self.onSelect = onSelect
        if let preloadedProxies {
            self._proxies = State(initialValue: preloadedProxies)
            self._loadError = State(initialValue: preloadedError)
        }
    }

    private var filteredProxies: [ProxyOptionItem] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return proxies }
        return proxies.filter { p in
            "\(p.name) \(p.protocolName) \(p.id)".lowercased().contains(q)
        }
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            LinearSearchField(
                text: $query,
                prompt: "搜索代理名称或地址",
                height: DS.controlHeightCompact,
                compactFont: true
            )

            if !loadError.isEmpty {
                Text(loadError)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.bad)
            }

            LinearBoundedScrollView(maxHeight: 240) {
                VStack(alignment: .leading, spacing: 6) {
                    directOptionRow
                    if !loading, let notice = Self.missingCurrentNotice(
                        selectedProxyId: selectedProxyId,
                        hasSelection: hasSelection,
                        proxies: proxies
                    ) {
                        Text(notice)
                            .font(DS.fontCompact)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                            .padding(.horizontal, 10)
                    }
                    ForEach(filteredProxies) { item in
                        proxyRow(item)
                    }
                    if loading {
                        Text("正在读取代理列表…")
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.muted)
                            .padding(.vertical, 6)
                    }
                }
            }
        }
        .onChange(of: preloadedProxies) { _, next in
            if let next {
                proxies = next
            }
        }
        .onChange(of: preloadedError) { _, next in
            if preloadedProxies != nil {
                loadError = next
            }
        }
        .task(id: "\(connectionKey):\(online)") {
            if lastConnectionKey != connectionKey {
                lastConnectionKey = connectionKey
                proxies = preloadedProxies ?? []
                loadError = preloadedProxies != nil ? preloadedError : ""
                testingIds = []
                qualityIds = []
                testResults = [:]
                qualityResults = [:]
                diagErrors = [:]
            }
            if let preloadedProxies {
                proxies = preloadedProxies
                loadError = preloadedError
                loading = false
                return
            }
            guard online else { return }
            await loadProxies()
        }
    }

    private var directOptionRow: some View {
        let chosen = hasSelection && selectedProxyId == nil
        return Button {
            selectedProxyId = nil
            onSelect?(nil)
        } label: {
            HStack(spacing: 8) {
                Image(systemName: chosen ? "largecircle.fill.circle" : "circle")
                    .font(DS.iconFont(13))
                    .foregroundStyle(chosen ? DS.accent : DS.muted)
                Text("直连（不使用代理）")
                    .font(DS.fontCompactSemibold)
                    .foregroundStyle(DS.ink)
                Spacer()
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 9)
            .background(chosen ? DS.accentBg : (hoveredDirect ? DS.hover : DS.surfaceSubtle))
            .overlay(RoundedRectangle(cornerRadius: DS.cornerRadius).strokeBorder(chosen ? DS.accent : DS.line, lineWidth: 1))
            .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
            .contentShape(Rectangle())
        }
        .buttonStyle(.linearPlain)
        .onHover { hoveredDirect = $0 }
    }

    private func proxyRow(_ item: ProxyOptionItem) -> some View {
        let chosen = hasSelection && selectedProxyId == item.id
        let isHovered = hoveredProxyId == item.id
        let tResult = testResults[item.id]
        let qResult = qualityResults[item.id]
        let dError = diagErrors[item.id]
        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Button {
                    selectedProxyId = item.id
                    onSelect?(item.id)
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: chosen ? "largecircle.fill.circle" : "circle")
                            .font(DS.iconFont(13))
                            .foregroundStyle(chosen ? DS.accent : DS.muted)
                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 6) {
                                Text(item.name)
                                    .font(DS.fontCompactSemibold)
                                    .foregroundStyle(DS.ink)
                                    .lineLimit(1)
                                Text("#\(item.id)")
                                    .font(DS.fontPriorityMeta)
                                    .monospacedDigit()
                                    .foregroundStyle(DS.muted)
                            }
                            Text(verbatim: "\(item.addressSummary) · \(Self.isSelectable(item) ? "可用" : "不可用")")
                                .font(DS.fontPriorityMeta)
                                .monospacedDigit()
                                .foregroundStyle(DS.muted)
                                .lineLimit(1)
                        }
                        Spacer(minLength: 4)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.linearPlain)
                .disabled(!Self.isSelectable(item))

                HStack(spacing: 6) {
                    Button(testingIds.contains(item.id) ? "测试中" : "测试连接") {
                        Task { await runProxyTest(item.id) }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(!online || testingIds.contains(item.id))

                    Button(qualityIds.contains(item.id) ? "检测中" : "质量检测") {
                        Task { await runQualityCheck(item.id) }
                    }
                    .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                    .disabled(!online || qualityIds.contains(item.id))
                }
            }

            if let tResult {
                let lines = Self.connectionLines(tResult)
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(Array(lines.enumerated()), id: \.offset) { index, line in
                        Text(verbatim: line)
                            .font(DS.fontResetTime)
                            .monospacedDigit()
                            .foregroundStyle(index == 0 ? (tResult.success ? DS.good : DS.bad) : DS.muted)
                    }
                }
            }
            if let qResult {
                VStack(alignment: .leading, spacing: 2) {
                    Text("\(Int(qResult.score.rounded())) 分 · \(qResult.grade)")
                        .font(DS.fontResetTime)
                        .monospacedDigit()
                        .foregroundStyle(DS.ink)
                    if !qResult.summary.isEmpty {
                        Text(verbatim: qResult.summary)
                            .font(DS.fontResetTime)
                            .foregroundStyle(DS.muted)
                    }
                    let exit = Self.joinedParts([qResult.exit_ip, qResult.country])
                    if !exit.isEmpty {
                        Text(verbatim: exit)
                            .font(DS.fontResetTime)
                            .monospacedDigit()
                            .foregroundStyle(DS.muted)
                    }
                    ForEach(Array(qResult.items.enumerated()), id: \.offset) { _, check in
                        Text(verbatim: Self.qualityItemLine(check))
                            .font(DS.fontResetTime)
                            .monospacedDigit()
                            .foregroundStyle(check.status == "fail" ? DS.bad : DS.muted)
                    }
                }
            }
            if let dError, !dError.isEmpty {
                Text(dError)
                    .font(DS.fontResetTime)
                    .foregroundStyle(DS.bad)
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .background(chosen ? DS.accentBg : (isHovered ? DS.hover : DS.surfaceSubtle))
        .overlay(RoundedRectangle(cornerRadius: DS.cornerRadius).strokeBorder(chosen ? DS.accent : DS.line, lineWidth: 1))
        .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
        .onHover { hovered in
            if hovered {
                hoveredProxyId = item.id
            } else if hoveredProxyId == item.id {
                hoveredProxyId = nil
            }
        }
    }

    private func loadProxies() async {
        loading = true
        defer { loading = false }
        do {
            proxies = try await RustBridge.shared.api("GET", "/proxies")
            loadError = ""
        } catch {
            loadError = error.localizedDescription
        }
    }

    private func runProxyTest(_ id: Int) async {
        testingIds.insert(id)
        diagErrors[id] = nil
        defer { testingIds.remove(id) }
        do {
            let result: ProxyTestReply = try await RustBridge.shared.api("POST", "/proxies/\(id)/test", body: .object([:]))
            testResults[id] = result
        } catch {
            diagErrors[id] = error.localizedDescription
        }
    }

    /// Only active proxies can be bound; the rest stay listed for diagnosis.
    static func isSelectable(_ item: ProxyOptionItem) -> Bool {
        item.status == "active"
    }

    static func missingCurrentNotice(selectedProxyId: Int?, hasSelection: Bool, proxies: [ProxyOptionItem]) -> String? {
        guard hasSelection, let id = selectedProxyId, !proxies.contains(where: { $0.id == id }) else { return nil }
        return "当前代理 #\(id) · 不在可用列表中"
    }

    static func joinedParts(_ parts: [String]) -> String {
        parts.filter { !$0.isEmpty }.joined(separator: " · ")
    }

    /// Headline with latency, then exit location, then the server message.
    static func connectionLines(_ result: ProxyTestReply) -> [String] {
        let latency = result.latency_ms.map { " · \(Int($0.rounded())) ms" } ?? ""
        var lines = ["\(result.success ? "连接成功" : "连接失败")\(latency)"]
        let location = joinedParts([result.ip_address, result.country, result.region, result.city])
        if !location.isEmpty { lines.append(location) }
        if !result.message.isEmpty { lines.append(result.message) }
        return lines
    }

    static func qualityItemLine(_ check: ProxyQualityCheck) -> String {
        let state: String
        switch check.status {
        case "pass": state = "通过"
        case "warn": state = "警告"
        case "fail": state = "失败"
        case "challenge": state = "挑战"
        default: state = check.status
        }
        let latency = check.latency_ms.map { "\(Int($0.rounded())) ms" } ?? "—"
        return joinedParts([check.target, state, latency, check.message])
    }

    private func runQualityCheck(_ id: Int) async {
        qualityIds.insert(id)
        diagErrors[id] = nil
        defer { qualityIds.remove(id) }
        do {
            let result: ProxyQualityReply = try await RustBridge.shared.api("POST", "/proxies/\(id)/quality-check", body: .object([:]))
            qualityResults[id] = result
        } catch {
            diagErrors[id] = error.localizedDescription
        }
    }
}
