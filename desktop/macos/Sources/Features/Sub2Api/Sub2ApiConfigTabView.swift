import AppKit
import SwiftUI

extension HostFieldIssue: Identifiable {
    public var id: String { "\(path):\(message)" }
}

/// Pure concurrency and uncertainty state machine matching `Sub2ApiConfig.tsx:480-560`.
public struct Sub2ApiConfigSession: Sendable, Equatable {
    public var document: Sub2ApiConfigTabView.ConfigDocumentDTO? = nil
    public var draft: [String: Sub2ApiConfigTabView.DraftChange] = [:]
    public var issues: [HostFieldIssue] = []
    public var errorText: String = ""
    public var messageText: String = ""
    public var hostOp: HostOperationReply? = nil
    public var applyUncertain: Bool = false
    public var ownOperation: Bool = false
    public var conflicted: Bool = false
    public private(set) var mutationSeq: UInt64 = 0

    public init() {}

    public mutating func beginMutation() -> UInt64 {
        mutationSeq &+= 1
        return mutationSeq
    }

    public func isCurrentMutation(_ seq: UInt64) -> Bool {
        mutationSeq == seq
    }

    public static func isRunning(_ op: HostOperationReply?) -> Bool {
        guard let s = op?.status else { return false }
        return s == "saving" || s == "restarting" || s == "restoring"
    }

    public mutating func applyLoaded(_ next: Sub2ApiConfigTabView.ConfigDocumentDTO, resetDraft: Bool, protectDraft: Bool = true) {
        if resetDraft || draft.isEmpty {
            conflicted = false
        } else if protectDraft,
                  let prev = document,
                  next.available,
                  (prev.revision != next.revision || prev.runtime_revision != next.runtime_revision)
        {
            conflicted = true
        }
        if conflicted {
            var locked = next
            locked.editable = false
            locked.reason = "远程配置或运行态已变更，请放弃本地更改或核对后重新编辑"
            document = locked
        } else {
            document = next
        }
        if resetDraft {
            draft.removeAll()
            issues.removeAll()
        }
    }

    public mutating func handleLoadFailure(_ message: String) {
        errorText = message
        if var existing = document {
            existing.editable = false
            existing.reason = message
            document = existing
        }
    }

    public mutating func recordObservedOperation(_ op: HostOperationReply) {
        ownOperation = false
        hostOp = op
    }

    public mutating func recordSubmittedOperation(_ op: HostOperationReply) {
        applyUncertain = false
        ownOperation = Self.isRunning(op)
        hostOp = op
        messageText = ""
    }

    public mutating func handleApplyFailure(_ message: String) {
        applyUncertain = true
        ownOperation = false
        errorText = message
        hostOp = HostOperationReply(status: "restarting", message: "提交结果待确认，正在查询操作状态", updated_at: nil)
    }

    public enum PollResolution: Sendable, Equatable {
        case keepPolling
        case reloadKeepingDraft
        case reloadAfterOwnFailure
        case reloadResettingDraft
    }

    public mutating func handlePolledOperation(_ nextOp: HostOperationReply) -> PollResolution {
        if !Self.isRunning(nextOp) && applyUncertain {
            let hostDesc = (nextOp.message?.isEmpty == false)
                ? nextOp.message!
                : (nextOp.status == "idle" ? "无操作记录" : nextOp.status)
            hostOp = HostOperationReply(
                status: "failed",
                message: "提交结果未确认；宿主机当前状态：\(hostDesc)。草稿已保留。",
                updated_at: nil
            )
            applyUncertain = false
            ownOperation = false
            return .reloadKeepingDraft
        }
        hostOp = nextOp
        errorText = ""
        if !Self.isRunning(nextOp) {
            let submittedLocally = ownOperation
            ownOperation = false
            applyUncertain = false
            if submittedLocally {
                return nextOp.status == "succeeded" ? .reloadResettingDraft : .reloadAfterOwnFailure
            }
            return .reloadKeepingDraft
        }
        return .keepPolling
    }

    public mutating func resetForConnection() {
        let nextSeq = mutationSeq &+ 1
        self = Sub2ApiConfigSession()
        self.mutationSeq = nextSeq
    }

    static func containsPath(_ parent: String, _ candidate: String) -> Bool {
        parent == candidate || candidate.hasPrefix("\(parent).") || candidate.hasPrefix("\(parent)[")
    }

    /// `a.b[0].c` → `["a.b[0].c", "a.b[0]", "a.b", "a"]`, matching `pathAncestors` in `Sub2ApiConfig.tsx`.
    static func pathAncestors(_ path: String) -> [String] {
        var out = [path]
        var idx = path.endIndex
        while idx > path.startIndex {
            idx = path.index(before: idx)
            if idx > path.startIndex, path[idx] == "." || path[idx] == "[" {
                out.append(String(path[..<idx]))
            }
        }
        return out
    }

    public mutating func removeField(_ path: String, configured: Bool) -> Bool {
        if configured {
            draft[path] = Sub2ApiConfigTabView.DraftChange(path: path, remove: true, value: nil)
            issues.removeAll { Self.containsPath(path, $0.path) }
            messageText = ""
            return false
        }
        return undoField(path)
    }

    /// Removes a single field's local draft and returns `true` if the last draft item was
    /// cleared while the document was locked by a conflict or load failure.
    public mutating func undoField(_ path: String) -> Bool {
        draft.removeValue(forKey: path)
        issues.removeAll { Self.containsPath(path, $0.path) }
        messageText = ""
        guard draft.isEmpty else { return false }
        let needsReload = conflicted || document?.editable == false || document == nil
        conflicted = false
        if needsReload {
            errorText = ""
        }
        return needsReload
    }

    /// Returns `true` if a reload is required to clear a remote conflict or load-failure lock.
    public mutating func discardAll() -> Bool {
        let needsReload = conflicted || document?.editable == false || document == nil
        draft.removeAll()
        issues.removeAll()
        messageText = ""
        conflicted = false
        if needsReload {
            errorText = ""
        }
        return needsReload
    }
}

@MainActor
@Observable
public final class Sub2ApiConfigController {
    public var session = Sub2ApiConfigSession()
    public private(set) var boundConnectionKey: String = ""
    public private(set) var isMounted: Bool = true
    public private(set) var isActiveTab: Bool = true
    public private(set) var loadingBusy: Bool = false
    public private(set) var mutatingBusy: Bool = false
    public private(set) var loadSeq: UInt64 = 0
    public private(set) var statusSeq: UInt64 = 0
    public private(set) var statusChecked: Bool = false
    public var confirmModalToken: UInt64? = nil

    public var busy: Bool { loadingBusy || mutatingBusy }
    public var isOperationRunning: Bool { Sub2ApiConfigSession.isRunning(session.hostOp) }

    public init() {}

    public func isBlocked(online: Bool) -> Bool {
        busy || isOperationRunning || !online || session.document?.editable != true
    }

    @discardableResult
    public func bindConnection(_ key: String) -> Bool {
        guard boundConnectionKey != key else { return false }
        boundConnectionKey = key
        loadSeq &+= 1
        statusSeq &+= 1
        statusChecked = false
        loadingBusy = false
        mutatingBusy = false
        confirmModalToken = nil
        session.resetForConnection()
        return true
    }

    public func setActive(_ active: Bool) {
        isActiveTab = active
        if !active {
            statusSeq &+= 1
        }
    }

    public func didAppear(active: Bool) {
        isMounted = true
        isActiveTab = active
    }

    public func didDisappear() {
        isMounted = false
        statusSeq &+= 1
        _ = session.beginMutation()
        loadingBusy = false
        mutatingBusy = false
    }

    public func invalidateStatusReads() {
        statusSeq &+= 1
    }

    func beginLoad() -> UInt64 {
        loadSeq &+= 1
        loadingBusy = true
        return loadSeq
    }

    func finishLoad(_ seq: UInt64, capturedKey: String, store: AppStore?) {
        if isCurrentLoad(seq, capturedKey: capturedKey, store: store) {
            loadingBusy = false
        }
    }

    func isCurrentLoad(_ seq: UInt64, capturedKey: String, store: AppStore?) -> Bool {
        isMounted
            && loadSeq == seq
            && boundConnectionKey == capturedKey
            && (store == nil || store?.connectionKey == capturedKey)
    }

    func beginStatusRead() -> UInt64 {
        statusChecked = true
        statusSeq &+= 1
        return statusSeq
    }

    func isCurrentStatusRead(_ seq: UInt64, capturedKey: String, store: AppStore?) -> Bool {
        isMounted
            && isActiveTab
            && statusSeq == seq
            && boundConnectionKey == capturedKey
            && (store == nil || store?.connectionKey == capturedKey)
    }

    func beginMutation() -> UInt64 {
        statusSeq &+= 1
        mutatingBusy = true
        return session.beginMutation()
    }

    func finishMutation(_ seq: UInt64, capturedKey: String, store: AppStore?) {
        if canAcceptMutation(seq, capturedKey: capturedKey, store: store) {
            mutatingBusy = false
        }
    }

    func canAcceptMutation(_ seq: UInt64, capturedKey: String, store: AppStore?) -> Bool {
        isMounted
            && session.isCurrentMutation(seq)
            && boundConnectionKey == capturedKey
            && (store == nil || store?.connectionKey == capturedKey)
    }

    func canPresentConfirmModal(_ seq: UInt64, capturedKey: String, store: AppStore?) -> Bool {
        canAcceptMutation(seq, capturedKey: capturedKey, store: store)
            && isActiveTab
            && (store == nil || store?.page == .features)
    }

    public func dismissConfirmModal(store: AppStore?) {
        if let store, let token = confirmModalToken {
            confirmModalToken = nil
            store.dismissWindowModal(matching: token)
        } else {
            confirmModalToken = nil
        }
    }
}

/// Matches `Sub2ApiConfig` in `desktop/src/Sub2ApiConfig.tsx`.
public struct Sub2ApiConfigTabView: View {
    public let store: AppStore
    public let active: Bool
    public let online: Bool
    public let connectionKey: String

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    public struct CatalogGroup: Codable, Sendable, Equatable, Identifiable {
        public var id: String
        public var label: String

        public init(id: String, label: String) {
            self.id = id
            self.label = label
        }
    }

    public struct CatalogField: Codable, Sendable, Equatable, Identifiable {
        public var id: String { path }
        public var path: String
        public var group: String
        public var type: String
        public var type_label: String
        public var description: String
        public var range: String
        public var default_text: String
        public var default_value: JSONValue?
        public var has_default: Bool
        public var nullable: Bool?
        public var sensitive: Bool
        public var `internal`: Bool
        public var editable: Bool
        public var status: String
        public var source_url: String
        public var env: [String]
        public var choices: [String]?
        public let searchHaystack: String
        public let summaryLine: String

        private enum CodingKeys: String, CodingKey {
            case path, group, type, type_label, description, range, default_text
            case default_value, has_default, nullable, sensitive
            case `internal` = "internal"
            case editable, status, source_url, env, choices
        }

        /// Only `path` is required: the shared Rust layer checks the response header, not each catalog entry,
        /// so one missing key must not fail the whole page. A field without `editable` stays read-only.
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            let path = try c.decode(String.self, forKey: .path)
            let description = try c.decodeIfPresent(String.self, forKey: .description) ?? ""
            let env = try c.decodeIfPresent([String].self, forKey: .env) ?? []
            self.path = path
            self.group = try c.decodeIfPresent(String.self, forKey: .group) ?? ""
            self.type = try c.decodeIfPresent(String.self, forKey: .type) ?? ""
            self.type_label = try c.decodeIfPresent(String.self, forKey: .type_label) ?? ""
            self.description = description
            self.range = try c.decodeIfPresent(String.self, forKey: .range) ?? ""
            self.default_text = try c.decodeIfPresent(String.self, forKey: .default_text) ?? ""
            self.default_value = try c.decodeIfPresent(JSONValue.self, forKey: .default_value)
            self.has_default = try c.decodeIfPresent(Bool.self, forKey: .has_default) ?? false
            self.nullable = try c.decodeIfPresent(Bool.self, forKey: .nullable)
            self.sensitive = try c.decodeIfPresent(Bool.self, forKey: .sensitive) ?? false
            self.internal = try c.decodeIfPresent(Bool.self, forKey: .internal) ?? false
            self.editable = try c.decodeIfPresent(Bool.self, forKey: .editable) ?? false
            self.status = try c.decodeIfPresent(String.self, forKey: .status) ?? ""
            self.source_url = try c.decodeIfPresent(String.self, forKey: .source_url) ?? ""
            self.env = env
            self.choices = try c.decodeIfPresent([String].self, forKey: .choices)
            self.searchHaystack = "\(path) \(description) \(env.joined(separator: " "))".lowercased()
            self.summaryLine = description.components(separatedBy: CharacterSet(charactersIn: "。\n")).first ?? description
        }

        public func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(path, forKey: .path)
            try c.encode(group, forKey: .group)
            try c.encode(type, forKey: .type)
            try c.encode(type_label, forKey: .type_label)
            try c.encode(description, forKey: .description)
            try c.encode(range, forKey: .range)
            try c.encode(default_text, forKey: .default_text)
            try c.encodeIfPresent(default_value, forKey: .default_value)
            try c.encode(has_default, forKey: .has_default)
            try c.encodeIfPresent(nullable, forKey: .nullable)
            try c.encode(sensitive, forKey: .sensitive)
            try c.encode(`internal`, forKey: .internal)
            try c.encode(editable, forKey: .editable)
            try c.encode(status, forKey: .status)
            try c.encode(source_url, forKey: .source_url)
            try c.encode(env, forKey: .env)
            try c.encodeIfPresent(choices, forKey: .choices)
        }
    }

    public struct FieldRuntimeValue: Codable, Sendable, Equatable {
        public var configured: Bool
        public var yaml: JSONValue?
        public var effective: JSONValue?
        public var source: String
        public var environment: String?
        public var editable: Bool

        public init(
            configured: Bool,
            yaml: JSONValue?,
            effective: JSONValue?,
            source: String,
            environment: String?,
            editable: Bool
        ) {
            self.configured = configured
            self.yaml = yaml
            self.effective = effective
            self.source = source
            self.environment = environment
            self.editable = editable
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            configured = try c.decodeIfPresent(Bool.self, forKey: .configured) ?? false
            yaml = try c.decodeIfPresent(JSONValue.self, forKey: .yaml)
            effective = try c.decodeIfPresent(JSONValue.self, forKey: .effective)
            source = try c.decodeIfPresent(String.self, forKey: .source) ?? ""
            environment = try c.decodeIfPresent(String.self, forKey: .environment)
            editable = try c.decodeIfPresent(Bool.self, forKey: .editable) ?? false
        }
    }

    public struct CatalogPayload: Codable, Sendable, Equatable {
        public var version: String
        public var revision: String
        public var groups: [CatalogGroup]
        public var fields: [CatalogField]
        public let internalChildrenByPath: [String: [CatalogField]]

        private enum CodingKeys: String, CodingKey {
            case version, revision, groups, fields
        }

        private static func buildInternalChildrenIndex(_ fields: [CatalogField]) -> [String: [CatalogField]] {
            let internals = fields.filter { $0.internal && $0.status == "internal" }
            guard !internals.isEmpty else { return [:] }
            var index: [String: [CatalogField]] = [:]
            for f in fields where !f.internal {
                let dotPrefix = "\(f.path)."
                let bracketPrefix = "\(f.path)["
                let matched = internals.filter { c in
                    c.path == f.path || c.path.hasPrefix(dotPrefix) || c.path.hasPrefix(bracketPrefix)
                }
                if !matched.isEmpty {
                    index[f.path] = matched
                }
            }
            return index
        }

        public init(version: String = "", revision: String = "", groups: [CatalogGroup] = [], fields: [CatalogField] = []) {
            self.version = version
            self.revision = revision
            self.groups = groups
            self.fields = fields
            self.internalChildrenByPath = Self.buildInternalChildrenIndex(fields)
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            let fields = try c.decode([CatalogField].self, forKey: .fields)
            self.version = try c.decode(String.self, forKey: .version)
            self.revision = try c.decode(String.self, forKey: .revision)
            self.groups = try c.decode([CatalogGroup].self, forKey: .groups)
            self.fields = fields
            self.internalChildrenByPath = Self.buildInternalChildrenIndex(fields)
        }

        public func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(version, forKey: .version)
            try c.encode(revision, forKey: .revision)
            try c.encode(groups, forKey: .groups)
            try c.encode(fields, forKey: .fields)
        }
    }

    public struct ConfigDocumentDTO: Codable, Sendable, Equatable {
        public var available: Bool
        public var editable: Bool
        public var reason: String
        public var version: String
        public var commit: String
        public var healthy: Bool
        public var revision: String
        public var runtime_revision: String
        public var catalog: CatalogPayload
        public var values: [String: FieldRuntimeValue]
        public var unknown: [HostFieldIssue]

        public init(
            available: Bool = true,
            editable: Bool = true,
            reason: String = "",
            version: String = "",
            commit: String = "",
            healthy: Bool = true,
            revision: String = "",
            runtime_revision: String = "",
            catalog: CatalogPayload = CatalogPayload(),
            values: [String: FieldRuntimeValue] = [:],
            unknown: [HostFieldIssue] = []
        ) {
            self.available = available
            self.editable = editable
            self.reason = reason
            self.version = version
            self.commit = commit
            self.healthy = healthy
            self.revision = revision
            self.runtime_revision = runtime_revision
            self.catalog = catalog
            self.values = values
            self.unknown = unknown
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            available = try c.decodeIfPresent(Bool.self, forKey: .available) ?? false
            editable = try c.decodeIfPresent(Bool.self, forKey: .editable) ?? false
            reason = try c.decodeIfPresent(String.self, forKey: .reason) ?? ""
            version = try c.decodeIfPresent(String.self, forKey: .version) ?? ""
            commit = try c.decodeIfPresent(String.self, forKey: .commit) ?? ""
            healthy = try c.decodeIfPresent(Bool.self, forKey: .healthy) ?? false
            revision = try c.decodeIfPresent(String.self, forKey: .revision) ?? ""
            runtime_revision = try c.decodeIfPresent(String.self, forKey: .runtime_revision) ?? ""
            catalog = try c.decodeIfPresent(CatalogPayload.self, forKey: .catalog) ?? CatalogPayload()
            values = try c.decodeIfPresent([String: FieldRuntimeValue].self, forKey: .values) ?? [:]
            unknown = try c.decodeIfPresent([HostFieldIssue].self, forKey: .unknown) ?? []
        }
    }

    public struct DraftChange: Sendable, Equatable {
        public var path: String
        public var remove: Bool
        public var value: JSONValue?
        public var rawStructuredText: String?
        public var rawScalarText: String?

        public init(
            path: String,
            remove: Bool,
            value: JSONValue? = nil,
            rawStructuredText: String? = nil,
            rawScalarText: String? = nil
        ) {
            self.path = path
            self.remove = remove
            self.value = value
            self.rawStructuredText = rawStructuredText
            self.rawScalarText = rawScalarText
        }

        public var jsonObject: JSONValue {
            var obj: [String: JSONValue] = [
                "path": .string(path),
                "remove": .bool(remove),
            ]
            if !remove, let value { obj["value"] = value }
            return .object(obj)
        }
    }

    @State var controller = Sub2ApiConfigController()
    @State var selectedGroup: String = "server"
    @State private var query: String = ""
    @State private var filterMode: String = "all"
    @State private var showSourceLegend: Bool = false
    @State private var expandedDescriptions: Set<String> = []
    @State private var revealedPaths: Set<String> = []
    @State private var scrollTargetPath: String? = nil

    func resetTransientViewState() {
        query = ""
        filterMode = "all"
        expandedDescriptions.removeAll()
        revealedPaths.removeAll()
        scrollTargetPath = nil
    }

    public init(store: AppStore, active: Bool, online: Bool, connectionKey: String) {
        self.store = store
        self.active = active
        self.online = online
        self.connectionKey = connectionKey
    }

    var isOperationRunning: Bool {
        controller.isOperationRunning
    }

    var isBlocked: Bool {
        controller.isBlocked(online: online)
    }

    private var visibleFields: [CatalogField] {
        guard let doc = controller.session.document else { return [] }
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let childrenByPath = doc.catalog.internalChildrenByPath
        return doc.catalog.fields.filter { f in
            if f.internal { return false }
            if q.isEmpty && f.group != selectedGroup { return false }
            if !Self.searchMatches(f, children: childrenByPath[f.path] ?? [], needle: q) {
                return false
            }
            if filterMode == "configured" {
                return doc.values[f.path]?.configured == true || controller.session.draft[f.path] != nil
            }
            if filterMode == "changed" {
                return controller.session.draft[f.path] != nil
            }
            return true
        }
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            headerStrip
                .padding(.horizontal, 18)
                .padding(.vertical, 12)

            Rectangle().fill(DS.line).frame(height: 1)

            Sub2ApiVersionCardView(
                active: active,
                online: online,
                connectionKey: connectionKey,
                knownVersion: controller.session.document?.version ?? "",
                embedded: true
            ) {
                Task { await loadConfig(resetDraft: false) }
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 10)

            Rectangle().fill(DS.line).frame(height: 1)

            searchAndFilterBar
                .padding(.horizontal, 18)
                .padding(.vertical, 10)

            if let notice = Self.reasonNotice(controller.session.document) {
                Rectangle().fill(DS.line).frame(height: 1)
                Text(notice.text)
                    .font(DS.fontCompactMedium)
                    .foregroundStyle(notice.warning ? DS.warn : DS.muted)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 18)
                    .padding(.vertical, 8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(notice.warning ? DS.warnBg : DS.surfaceSubtle)
            }

            if !controller.session.issues.isEmpty {
                Rectangle().fill(DS.line).frame(height: 1)
                LinearBoundedScrollView(maxHeight: 120) {
                    VStack(alignment: .leading, spacing: 4) {
                        ForEach(Array(controller.session.issues.enumerated()), id: \.offset) { _, issue in
                            HStack(alignment: .firstTextBaseline, spacing: 0) {
                                Button {
                                    locate(issue.path)
                                } label: {
                                    Text(verbatim: Self.issueLabel(issue))
                                        .underline()
                                        .contentShape(Rectangle())
                                }
                                .buttonStyle(.linearPlain)
                                Text("：\(issue.message)")
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            .font(DS.fontCompact)
                            .foregroundStyle(DS.bad)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.horizontal, 18)
                .padding(.vertical, 8)
                .background(DS.badBg)
            }

            Rectangle().fill(DS.line).frame(height: 1)

            if let doc = controller.session.document, doc.available {
                HStack(alignment: .top, spacing: 0) {
                    groupSidebar(doc)
                    Rectangle().fill(DS.line).frame(width: 1)
                    fieldsPane(doc)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                VStack {
                    Spacer()
                    let unavailableReason = controller.session.document?.reason ?? ""
                    let fallbackMsg = !controller.session.errorText.isEmpty
                        ? controller.session.errorText
                        : (!unavailableReason.isEmpty ? unavailableReason : "暂无可用配置数据")
                    LinearEmptyState(
                        icon: (controller.session.errorText.isEmpty && unavailableReason.isEmpty) ? "slider.horizontal.3" : "exclamationmark.triangle",
                        message: controller.busy ? "正在读取 Sub2API 配置目录…" : fallbackMsg
                    )
                    Spacer()
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }

            Rectangle().fill(DS.line).frame(height: 1)

            bottomActionBar
                .padding(.horizontal, 18)
                .padding(.vertical, 12)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .linearSurface(.flat, radius: DS.modalRadius, background: DS.surface)
        .onAppear {
            controller.didAppear(active: active)
            bindConnectionIfNeeded()
        }
        .onDisappear {
            controller.didDisappear()
        }
        .onChange(of: active) { _, next in
            controller.setActive(next)
        }
        .onChange(of: connectionKey) { _, _ in
            bindConnectionIfNeeded()
        }
        .onChange(of: controller.session.issues) { _, nextIssues in
            guard let first = nextIssues.first(where: { !$0.path.isEmpty }) else { return }
            locate(first.path)
        }
        .onChange(of: query) { _, next in
            guard let doc = controller.session.document else { return }
            let needle = next.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            expandedDescriptions.formUnion(Self.fieldsExpandedForSearch(doc, needle: needle))
        }
        .task(id: "\(connectionKey):\(active):\(online)") {
            bindConnectionIfNeeded()
            controller.setActive(active)
            guard active else { return }
            let capturedKey = store.connectionKey
            if online && !controller.isOperationRunning {
                async let statusRefresh: Void = controller.refreshOperationStatus(capturedKey: capturedKey, store: store)
                async let configLoad: Void = loadConfig(resetDraft: false, protectDraft: true)
                _ = await (statusRefresh, configLoad)
            } else {
                if online || !controller.statusChecked {
                    await controller.refreshOperationStatus(capturedKey: capturedKey, store: store)
                }
                guard !Task.isCancelled,
                      controller.boundConnectionKey == capturedKey,
                      store.connectionKey == capturedKey
                else { return }
                if online && !controller.isOperationRunning {
                    await loadConfig(resetDraft: false, protectDraft: true)
                }
            }
        }
        .task(id: "\(connectionKey):\(isOperationRunning)") {
            guard isOperationRunning else { return }
            controller.invalidateStatusReads()
            let capturedKey = store.connectionKey
            while !Task.isCancelled
                && controller.isOperationRunning
                && controller.boundConnectionKey == capturedKey
                && store.connectionKey == capturedKey
            {
                try? await Task.sleep(for: .milliseconds(1500))
                guard !Task.isCancelled,
                      controller.boundConnectionKey == capturedKey,
                      store.connectionKey == capturedKey
                else { return }
                guard let resolution = await controller.pollOperationOnce(
                    capturedKey: capturedKey,
                    store: store
                ) else { return }
                switch resolution {
                case .keepPolling:
                    break
                case .reloadResettingDraft:
                    Task { await loadConfig(resetDraft: true, protectDraft: false, forceOnline: true) }
                    return
                case .reloadAfterOwnFailure:
                    Task { await loadConfig(resetDraft: false, protectDraft: false, forceOnline: true) }
                    return
                case .reloadKeepingDraft:
                    Task { await loadConfig(resetDraft: false, protectDraft: true, forceOnline: true) }
                    return
                }
            }
        }
    }

    private var headerStrip: some View {
        HStack(spacing: 10) {
            Text("Sub2API 配置")
                .font(DS.fontDialogTitle)
                .foregroundStyle(DS.ink)

            if let doc = controller.session.document {
                if !doc.commit.isEmpty {
                    Text(verbatim: String(doc.commit.prefix(8)))
                        .font(DS.fontMono12)
                        .foregroundStyle(DS.ink)
                }
                Text(doc.healthy ? "服务健康" : "服务异常")
                    .font(DS.fontCompactMedium)
                    .foregroundStyle(doc.healthy ? DS.good : DS.bad)
                if !doc.catalog.version.isEmpty {
                    Text("说明 \(doc.catalog.version)")
                        .font(DS.fontCompact)
                        .monospacedDigit()
                        .foregroundStyle(DS.muted)
                }
            }

            Spacer()

            Button {
                Task { await loadConfig(resetDraft: true, protectDraft: false) }
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "arrow.clockwise")
                        .font(DS.iconFont(12, weight: .medium))
                    Text("刷新")
                }
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
            .disabled(controller.busy || isOperationRunning || !online || !controller.session.draft.isEmpty)
        }
    }

    private var searchAndFilterBar: some View {
        let filterLabel: String = {
            switch filterMode {
            case "configured": return "已配置"
            case "changed": return controller.session.draft.isEmpty ? "已修改" : "已修改 (\(controller.session.draft.count))"
            default: return "全部字段"
            }
        }()
        return HStack(spacing: 10) {
            LinearSearchField(
                text: $query,
                prompt: "搜索字段、路径或中文含义",
                height: DS.controlHeightCompact,
                compactFont: true
            )

            LinearSelect(
                label: filterLabel,
                accessibilityTitle: "字段筛选",
                height: DS.controlHeightCompact,
                minWidth: 124,
                compactFont: true,
                entries: [
                    LinearMenuEntry(id: "all", title: "全部字段", checked: filterMode == "all") { filterMode = "all" },
                    LinearMenuEntry(id: "configured", title: "已配置", checked: filterMode == "configured") { filterMode = "configured" },
                    LinearMenuEntry(id: "changed", title: "已修改 (\(controller.session.draft.count))", checked: filterMode == "changed") { filterMode = "changed" },
                ]
            )
        }
    }

    private func groupSidebar(_ doc: ConfigDocumentDTO) -> some View {
        var countsByGroup: [String: (total: Int, changed: Int)] = [:]
        for f in doc.catalog.fields where !f.internal {
            var entry = countsByGroup[f.group] ?? (0, 0)
            entry.total += 1
            if controller.session.draft[f.path] != nil {
                entry.changed += 1
            }
            countsByGroup[f.group] = entry
        }
        let isQueryEmpty = query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        return ScrollView {
            VStack(alignment: .leading, spacing: 3) {
                ForEach(doc.catalog.groups) { g in
                    if let stats = countsByGroup[g.id], stats.total > 0 {
                        let isSelected = isQueryEmpty && selectedGroup == g.id
                        Button {
                            selectedGroup = g.id
                            query = ""
                        } label: {
                            HStack(spacing: 6) {
                                Text(g.label)
                                    .font(isSelected ? DS.fontCompactSemibold : DS.fontCompact)
                                    .foregroundStyle(isSelected ? DS.accent : DS.ink)
                                    .lineLimit(1)
                                Spacer(minLength: 4)
                                if stats.changed > 0 {
                                    Circle()
                                        .fill(DS.accent)
                                        .frame(width: 5, height: 5)
                                }
                                Text("\(stats.total)")
                                    .font(DS.fontResetTime)
                                    .monospacedDigit()
                                    .foregroundStyle(isSelected ? DS.accent : DS.muted)
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 8)
                            .background(isSelected ? DS.accentBg : DS.clear)
                            .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
                        }
                        .buttonStyle(.linearPlain)
                    }
                }
            }
            .padding(10)
        }
        .frame(width: 218)
        .frame(maxHeight: .infinity)
    }

    private func groupJumpPrefixes(for fields: [CatalogField]) -> [(label: String, firstPath: String)] {
        guard fields.count >= 12 else { return [] }
        var seen = Set<String>()
        var jumps: [(label: String, firstPath: String)] = []
        for field in fields {
            let parts = field.path.split(separator: ".")
            let key: String
            if parts.count >= 3 {
                key = "\(parts[0]).\(parts[1])"
            } else if let first = parts.first {
                key = String(first)
            } else {
                continue
            }
            if seen.insert(key).inserted {
                jumps.append((label: key, firstPath: field.path))
            }
        }
        return jumps.count >= 2 ? jumps : []
    }

    private func fieldsPane(_ doc: ConfigDocumentDTO) -> some View {
        let fields = visibleFields
        let activeGroupLabel = doc.catalog.groups.first(where: { $0.id == selectedGroup })?.label ?? selectedGroup
        let isSearching = !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let issuesByPath = Self.issuesByField(controller.session.issues, fields: doc.catalog.fields)
        let prefixJumps = isSearching ? [] : groupJumpPrefixes(for: fields)

        return ScrollViewReader { scrollProxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Text("\(fields.count) 个字段")
                                .font(DS.fontResetTime)
                                .monospacedDigit()
                                .foregroundStyle(DS.muted)
                            Spacer()
                            Button {
                                showSourceLegend.toggle()
                            } label: {
                                HStack(spacing: 4) {
                                    Image(systemName: showSourceLegend ? "arrowtriangle.down.fill" : "arrowtriangle.right.fill")
                                        .font(DS.iconFont(8))
                                    Text("配置值来源")
                                        .font(DS.fontResetTime)
                                }
                                .foregroundStyle(DS.muted)
                            }
                            .buttonStyle(.linearPlain)
                        }

                        if showSourceLegend {
                            Text("优先级：宿主机环境变量 (ENV) > config.yaml 显式配置 > Sub2API 内置默认值。被 ENV 覆盖的项只读。")
                                .font(DS.fontResetTime)
                                .foregroundStyle(DS.muted)
                                .padding(8)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(DS.surfaceSubtle)
                                .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
                        }

                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Text(isSearching ? "搜索结果" : activeGroupLabel)
                                .font(DS.fontSectionTitle)
                                .foregroundStyle(DS.ink)
                            Text("\(fields.count)")
                                .font(DS.fontCompact)
                                .monospacedDigit()
                                .foregroundStyle(DS.muted)
                        }

                        if !prefixJumps.isEmpty {
                            FlowLayout(horizontalSpacing: 6, verticalSpacing: 6) {
                                ForEach(prefixJumps, id: \.firstPath) { jump in
                                    Button {
                                        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.16)) {
                                            scrollProxy.scrollTo(jump.firstPath, anchor: .top)
                                        }
                                    } label: {
                                        Text(verbatim: jump.label)
                                            .font(DS.fontMono11)
                                            .foregroundStyle(DS.muted)
                                            .padding(.horizontal, 8)
                                            .padding(.vertical, 3)
                                            .linearSurface(.flat, radius: DS.insetRadius, background: DS.surfaceSubtle)
                                            .contentShape(Rectangle())
                                    }
                                    .buttonStyle(.linearPlain)
                                }
                            }
                            .padding(.top, 2)
                        }
                    }
                    .padding(.horizontal, 20)
                    .padding(.vertical, 14)

                    Rectangle().fill(DS.line).frame(height: 1)

                    if fields.isEmpty {
                        LinearEmptyState(icon: "magnifyingglass", message: "当前筛选下没有匹配的配置字段")
                    } else {
                        ForEach(Array(fields.enumerated()), id: \.element.id) { idx, field in
                            fieldRow(field, doc: doc, fieldIssues: issuesByPath[field.path] ?? [])
                                .id(field.path)
                            if idx < fields.count - 1 {
                                Rectangle().fill(DS.hairline).frame(height: 0.5)
                            }
                        }
                    }
                }
            }
            .onChange(of: scrollTargetPath) { _, target in
                guard let target else { return }
                DispatchQueue.main.async {
                    withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
                        scrollProxy.scrollTo(target, anchor: .center)
                    }
                    scrollTargetPath = nil
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// Search covers the field's path, description and env names plus those of its internal sub-fields.
    nonisolated static func searchMatches(_ field: CatalogField, children: [CatalogField], needle: String) -> Bool {
        needle.isEmpty
            || field.searchHaystack.contains(needle)
            || children.contains { $0.searchHaystack.contains(needle) }
    }

    /// Public fields whose internal sub-fields match the search; their full description opens so the match is visible.
    nonisolated static func fieldsExpandedForSearch(_ doc: ConfigDocumentDTO, needle: String) -> Set<String> {
        guard !needle.isEmpty else { return [] }
        var out = Set<String>()
        for (path, children) in doc.catalog.internalChildrenByPath
        where children.contains(where: { $0.searchHaystack.contains(needle) }) {
            out.insert(path)
        }
        return out
    }

    nonisolated static func publicOwner(of path: String, in fields: [CatalogField]) -> CatalogField? {
        guard !path.isEmpty else { return nil }
        let byPath = Dictionary(fields.map { ($0.path, $0) }, uniquingKeysWith: { first, _ in first })
        for anc in Sub2ApiConfigSession.pathAncestors(path) {
            if let field = byPath[anc], !field.internal { return field }
        }
        return nil
    }

    /// Each issue shows on every public field that owns its path; issues without a path (whole-file checks
    /// such as a changed revision or the 1 MiB limit) appear only in the global list.
    nonisolated static func issuesByField(_ issues: [HostFieldIssue], fields: [CatalogField]) -> [String: [HostFieldIssue]] {
        guard !issues.isEmpty else { return [:] }
        let publicPaths = Set(fields.lazy.filter { !$0.internal }.map(\.path))
        var map: [String: [HostFieldIssue]] = [:]
        for issue in issues where !issue.path.isEmpty {
            for anc in Sub2ApiConfigSession.pathAncestors(issue.path) where publicPaths.contains(anc) {
                map[anc, default: []].append(issue)
            }
        }
        return map
    }

    nonisolated static func issueLabel(_ issue: HostFieldIssue) -> String {
        issue.path.isEmpty ? "配置" : issue.path
    }

    /// The document's reason shows whenever it is set: as a warning when it locks editing, as a plain notice otherwise.
    nonisolated static func reasonNotice(_ doc: ConfigDocumentDTO?) -> (text: String, warning: Bool)? {
        guard let doc, doc.available, !doc.reason.isEmpty else { return nil }
        return (doc.reason, !doc.editable)
    }

    nonisolated static func operationFailed(_ status: String) -> Bool {
        ["failed", "restore_failed", "restored"].contains(status)
    }

    private func locate(_ path: String) {
        guard let doc = controller.session.document,
              let field = Self.publicOwner(of: path, in: doc.catalog.fields)
        else { return }
        query = ""
        let hiddenByFilter = (filterMode == "configured"
            && doc.values[field.path]?.configured != true
            && controller.session.draft[field.path] == nil)
            || (filterMode == "changed" && controller.session.draft[field.path] == nil)
        if hiddenByFilter {
            filterMode = "all"
        }
        selectedGroup = field.group
        if path != field.path {
            expandedDescriptions.insert(field.path)
        }
        scrollTargetPath = field.path
    }

    nonisolated static func effectiveFieldValue(
        field: CatalogField,
        runtime: FieldRuntimeValue?,
        change: DraftChange?
    ) -> JSONValue? {
        if let c = change {
            return c.remove ? field.default_value : c.value
        }
        if runtime?.environment != nil {
            return runtime?.effective ?? field.default_value
        }
        if runtime?.configured == true {
            return runtime?.yaml
        }
        return runtime?.effective ?? field.default_value
    }

    private func fieldRow(_ field: CatalogField, doc: ConfigDocumentDTO, fieldIssues: [HostFieldIssue]) -> some View {
        let runtime = doc.values[field.path]
        let change = controller.session.draft[field.path]
        let configured = change != nil ? (change?.remove != true) : (runtime?.configured == true)
        let overridden = runtime?.environment != nil
        let fieldEditable = !isBlocked && field.editable && runtime?.editable != false && !overridden
        let effectiveVal = Self.effectiveFieldValue(field: field, runtime: runtime, change: change)
        let summaryLine = field.summaryLine
        let children = doc.catalog.internalChildrenByPath[field.path] ?? []
        let isNoteOpen = expandedDescriptions.contains(field.path)
        let sourceText: String = {
            if let envName = runtime?.environment { return "环境变量 \(envName)" }
            if field.status == "reserved" { return "保留字段 · 只读" }
            if !field.editable || runtime?.editable == false { return "只读" }
            if configured { return "config.yaml 已配置" }
            return field.has_default ? "使用默认值" : "未配置"
        }()

        return HStack(alignment: .top, spacing: 24) {
            VStack(alignment: .leading, spacing: 6) {
                Text(summaryLine)
                    .font(DS.fontBodySemibold)
                    .foregroundStyle(DS.ink)

                Text(verbatim: field.path)
                    .font(DS.fontMono12)
                    .foregroundStyle(DS.muted)
                    .textSelection(.enabled)

                HStack(spacing: 8) {
                    Text(field.type_label)
                        .foregroundStyle(DS.muted)
                    Text(sourceText)
                        .foregroundStyle(overridden ? DS.warn : DS.muted)
                    if let change {
                        let diffBadge: (label: String, fg: Color, bg: Color) = {
                            if change.remove { return ("恢复默认", DS.bad, DS.badBg) }
                            if runtime?.configured != true { return ("新增", DS.good, DS.goodBg) }
                            return ("修改", DS.accent, DS.accentBg)
                        }()
                        Text(diffBadge.label)
                            .font(DS.fontResetTimeSemibold)
                            .foregroundStyle(diffBadge.fg)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1.5)
                            .background(diffBadge.bg)
                            .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
                    }
                }
                .font(DS.fontResetTime)

                Button {
                    if isNoteOpen {
                        expandedDescriptions.remove(field.path)
                    } else {
                        expandedDescriptions.insert(field.path)
                    }
                } label: {
                    HStack(spacing: 4) {
                        Image(systemName: isNoteOpen ? "chevron.down" : "chevron.right")
                            .font(DS.iconFont(9, weight: .semibold))
                        Text(children.isEmpty ? "完整说明" : "完整说明与内部字段（\(children.count)）")
                            .font(DS.fontResetTime)
                    }
                    .foregroundStyle(DS.muted)
                    .padding(.top, 2)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.linearPlain)

                if isNoteOpen {
                    VStack(alignment: .leading, spacing: 6) {
                        Text(field.description)
                            .font(DS.fontResetTime)
                            .foregroundStyle(DS.muted)
                            .fixedSize(horizontal: false, vertical: true)

                        Text("允许范围：\(field.range.isEmpty ? "官方未声明额外范围" : field.range)")
                            .font(DS.fontResetTime)
                            .foregroundStyle(DS.muted)

                        ForEach(children) { child in
                            VStack(alignment: .leading, spacing: 2) {
                                Text(verbatim: child.path)
                                    .font(DS.fontMono11)
                                    .foregroundStyle(DS.ink)
                                Text(child.description)
                                    .font(DS.fontResetTime)
                                    .foregroundStyle(DS.muted)
                                    .fixedSize(horizontal: false, vertical: true)
                                Text("\(child.type_label) · \(child.range)")
                                    .font(DS.fontUsageStat)
                                    .foregroundStyle(DS.muted)
                            }
                            .padding(6)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(DS.surface)
                            .clipShape(RoundedRectangle(cornerRadius: DS.badgeRadius))
                        }

                        HStack(spacing: 12) {
                            if let url = URL(string: field.source_url),
                               let scheme = url.scheme?.lowercased(),
                               scheme == "http" || scheme == "https"
                            {
                                Button {
                                    NSWorkspace.shared.open(url)
                                } label: {
                                    Text("官方源码")
                                        .font(DS.fontResetTimeSemibold)
                                        .foregroundStyle(DS.accent)
                                        .contentShape(Rectangle())
                                }
                                .buttonStyle(.linearPlain)
                            }
                            if fieldEditable, !configured, field.has_default, let defVal = field.default_value {
                                Button("写入默认值") {
                                    setFieldValue(field, defVal, explicit: true)
                                }
                                .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                            }
                        }
                    }
                    .padding(8)
                    .background(DS.surfaceSubtle)
                    .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            VStack(alignment: .leading, spacing: 6) {
                fieldInputControl(field: field, value: effectiveVal, change: change, editable: fieldEditable)

                VStack(alignment: .leading, spacing: 3) {
                    Text("默认: \(field.default_text.isEmpty ? "\"\"" : field.default_text)")
                    Text("范围: \(field.range.isEmpty ? "官方未声明额外范围" : field.range)")
                }
                .font(DS.fontResetTime)
                .foregroundStyle(DS.muted)

                if (runtime?.configured == true && fieldEditable) || change != nil {
                    HStack(spacing: 8) {
                        if runtime?.configured == true && fieldEditable && change?.remove != true {
                            Button("恢复默认") {
                                let shouldReload = controller.session.removeField(field.path, configured: runtime?.configured == true)
                                if shouldReload {
                                    Task { await loadConfig(resetDraft: true, protectDraft: false) }
                                }
                            }
                            .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                        }
                        if change != nil {
                            Button("撤销修改") {
                                let shouldReload = controller.session.undoField(field.path)
                                if shouldReload {
                                    Task { await loadConfig(resetDraft: true, protectDraft: false) }
                                }
                            }
                            .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                        }
                    }
                }

                ForEach(fieldIssues) { iss in
                    Text(iss.message).font(DS.fontResetTime).foregroundStyle(DS.bad)
                }
            }
            .frame(width: 320, alignment: .leading)
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 16)
        .background(change != nil ? DS.accentBg.opacity(0.28) : DS.clear)
    }

    @ViewBuilder
    private func fieldInputControl(
        field: CatalogField,
        value: JSONValue?,
        change: DraftChange?,
        editable: Bool
    ) -> some View {
        if field.type == "boolean" || field.type == "bool" {
            let b = value?.boolValue ?? false
            HStack(spacing: 8) {
                LinearSwitch(isOn: b, disabled: !editable, label: field.path) {
                    setFieldValue(field, .bool(!b))
                }
                Text(b ? "开启" : "关闭")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
            }
            .frame(height: 28)
        } else if let choices = field.choices, !choices.isEmpty {
            let cur = value?.stringValue ?? ""
            LinearSelect(
                label: cur.isEmpty ? "未设置" : cur,
                accessibilityTitle: field.path,
                height: DS.controlHeight,
                expandWidth: true,
                monospaced: true,
                mutedLabel: cur.isEmpty,
                disabled: !editable,
                entries: choices.map { opt in
                    LinearMenuEntry(id: opt, title: opt, checked: cur == opt) {
                        setFieldValue(field, .string(opt))
                    }
                }
            )
        } else if field.type == "array" || field.type == "object" {
            let rawText = change?.rawStructuredText ?? LightYAML.stringify(value)
            ConfigStructuredEditorView(textValue: rawText, editable: editable) { txt in
                let parsed = LightYAML.parseStructured(txt, expectedType: field.type)
                controller.session.draft[field.path] = DraftChange(
                    path: field.path,
                    remove: false,
                    value: parsed.value,
                    rawStructuredText: txt
                )
            }
        } else {
            let str = change?.rawScalarText ?? scalarString(value)
            let isSecret = field.sensitive && !revealedPaths.contains(field.path)
            let promptText: String = if value == nil {
                "未配置"
            } else if field.default_text == "\"\"" || field.default_text.isEmpty {
                "空字符串"
            } else {
                field.default_text
            }
            ConfigScalarEditorView(
                textValue: str,
                prompt: promptText,
                isSecret: isSecret,
                isSensitive: field.sensitive,
                editable: editable,
                onToggleSecret: {
                    if isSecret { revealedPaths.insert(field.path) } else { revealedPaths.remove(field.path) }
                },
                onTextChange: { setScalarText(field, $0) }
            )
        }
    }

    private var bottomActionBar: some View {
        HStack(spacing: 10) {
            if let op = controller.session.hostOp, !op.status.isEmpty, op.status != "idle" {
                Text("宿主机操作 (\(op.status))：\(op.message ?? "正在执行")")
                    .font(DS.fontCompactMedium)
                    .foregroundStyle(Self.operationFailed(op.status) ? DS.bad : DS.accent)
                    .fixedSize(horizontal: false, vertical: true)
            } else if !controller.session.errorText.isEmpty {
                Text(controller.session.errorText)
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.bad)
                    .fixedSize(horizontal: false, vertical: true)
            } else if !controller.session.messageText.isEmpty {
                Text(controller.session.messageText)
                    .font(DS.fontCompactMedium)
                    .foregroundStyle(DS.good)
            } else {
                Text(controller.session.draft.isEmpty ? "没有待应用的修改" : "已修改 \(controller.session.draft.count) 项")
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(controller.session.draft.isEmpty ? DS.muted : DS.accent)
            }

            if !controller.session.issues.isEmpty {
                Text("\(controller.session.issues.count) 项检查错误")
                    .font(DS.fontCompactMedium)
                    .monospacedDigit()
                    .foregroundStyle(DS.bad)
            }

            if !controller.session.draft.isEmpty {
                Button("撤销全部") {
                    let shouldReload = controller.session.discardAll()
                    if shouldReload {
                        Task { await loadConfig(resetDraft: true, protectDraft: false) }
                    }
                }
                .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                .disabled(controller.busy || isOperationRunning)
            }

            Spacer()

            Button("检查配置") {
                Task { await validateChanges(openConfirm: false) }
            }
            .buttonStyle(LinearButtonStyle(variant: .secondary))
            .disabled(isBlocked || controller.session.draft.isEmpty)

            Button("应用并重启") {
                Task { await validateChanges(openConfirm: true) }
            }
            .buttonStyle(LinearButtonStyle(variant: .primary))
            .disabled(isBlocked || controller.session.draft.isEmpty)
        }
    }

    func presentConfirmApply() {
        let ctl = controller
        let token = store.presentWindowModal(onBackdrop: {
            if !ctl.mutatingBusy {
                ctl.dismissConfirmModal(store: store)
            }
        }) {
            confirmApplyCard(dismiss: {
                ctl.dismissConfirmModal(store: store)
            })
        }
        ctl.confirmModalToken = token
    }

    nonisolated public static func confirmSummaryValue(change: DraftChange, field: CatalogField?) -> String {
        if change.remove {
            return "<恢复默认>"
        }
        if field?.sensitive == true {
            return "替换为新值（已遮蔽）"
        }
        return LightYAML.stringify(change.value)
    }

    private func confirmApplyCard(dismiss: @escaping () -> Void) -> some View {
        let ctl = controller
        let fieldByPath = Dictionary(
            uniqueKeysWithValues: (ctl.session.document?.catalog.fields ?? []).map { ($0.path, $0) }
        )
        return LinearModalCard(
            title: "确认写入配置并重启 Sub2API",
            subtitle: "共 \(ctl.session.draft.count) 项变更通过校验，保存后将重启宿主机 Sub2API 进程",
            width: 520,
            closeDisabled: ctl.mutatingBusy,
            onClose: dismiss
        ) {
            LinearBoundedScrollView(maxHeight: 190) {
                VStack(alignment: .leading, spacing: 5) {
                    ForEach(ctl.session.draft.keys.sorted(), id: \.self) { k in
                        if let c = ctl.session.draft[k] {
                            let summaryVal = Self.confirmSummaryValue(change: c, field: fieldByPath[k])
                            Text(verbatim: "\(k): \(summaryVal)")
                                .font(DS.fontMono11)
                                .foregroundStyle(DS.ink)
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(10)
            .background(DS.surfaceSubtle)
            .clipShape(RoundedRectangle(cornerRadius: DS.insetRadius))
        } footer: {
            Spacer()
            Button("取消", action: dismiss)
                .buttonStyle(LinearButtonStyle(variant: .secondary))
                .disabled(ctl.mutatingBusy)
            Button(ctl.mutatingBusy ? "提交中…" : "确认写入并重启") {
                Task { await applyChanges() }
            }
            .buttonStyle(LinearButtonStyle(variant: .primary))
            .disabled(ctl.mutatingBusy)
        }
        .sub2opsDialogFocus(canBackdropDismiss: !ctl.mutatingBusy, onEscape: { if !ctl.mutatingBusy { dismiss() } })
    }

    private func scalarString(_ v: JSONValue?) -> String {
        guard let v else { return "" }
        switch v {
        case .string(let s): return s
        case .int(let i): return "\(i)"
        case .double(let d): return "\(d)"
        case .bool(let b): return b ? "true" : "false"
        default: return ""
        }
    }
}
