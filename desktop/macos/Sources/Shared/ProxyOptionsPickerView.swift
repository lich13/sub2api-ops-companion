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
                            Text(verbatim: item.addressSummary)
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
                let ipSuffix = tResult.ip_address.isEmpty ? "" : " · \(tResult.ip_address)"
                let latencySuffix = tResult.latency_ms.map { " · \(Int($0.rounded())) ms" } ?? ""
                Text(
                    tResult.success
                        ? "连接成功\(ipSuffix)\(latencySuffix)"
                        : (tResult.message.isEmpty ? "连接失败" : tResult.message)
                )
                .font(DS.fontResetTime)
                .monospacedDigit()
                .foregroundStyle(tResult.success ? DS.good : DS.bad)
            }
            if let qResult {
                Text("\(Int(qResult.score.rounded())) 分 · \(qResult.grade) · \(qResult.summary)")
                    .font(DS.fontResetTime)
                    .monospacedDigit()
                    .foregroundStyle(DS.ink)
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
