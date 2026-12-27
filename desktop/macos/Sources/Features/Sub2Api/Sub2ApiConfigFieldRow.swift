import AppKit
import SwiftUI

/// One configuration field: what it does and where its value comes from, next to its input.
/// It compares only what it shows, so typing, a status reply or a repeated read redraws the
/// fields it changed rather than the whole list.
struct Sub2ApiConfigFieldRow: View, Equatable {
    let field: Sub2ApiConfigTabView.CatalogField
    let runtime: Sub2ApiConfigTabView.FieldRuntimeValue?
    let change: Sub2ApiConfigTabView.DraftChange?
    /// False while the page as a whole does not accept input.
    let editable: Bool
    let issues: [HostFieldIssue]
    /// Internal fields described together with this one.
    let children: [Sub2ApiConfigTabView.CatalogField]
    let isNoteOpen: Bool
    let isRevealed: Bool
    /// Only for actions.
    let page: Sub2ApiConfigTabView

    nonisolated static func == (a: Self, b: Self) -> Bool {
        a.field == b.field && a.runtime == b.runtime && a.change == b.change && a.editable == b.editable
            && a.issues == b.issues && a.children == b.children
            && a.isNoteOpen == b.isNoteOpen && a.isRevealed == b.isRevealed
    }

    var body: some View {
        let configured = change != nil ? (change?.remove != true) : (runtime?.configured == true)
        let overridden = runtime?.environment != nil
        let fieldEditable = editable && field.editable && runtime?.editable != false && !overridden
        let effectiveVal = Sub2ApiConfigTabView.effectiveFieldValue(field: field, runtime: runtime, change: change)
        let sourceText: String = {
            if let envName = runtime?.environment { return "环境变量 \(envName)" }
            if field.status == "reserved" { return "保留字段 · 只读" }
            if !field.editable || runtime?.editable == false { return "只读" }
            if configured { return "config.yaml 已配置" }
            return field.has_default ? "使用默认值" : "未配置"
        }()

        HStack(alignment: .top, spacing: 24) {
            VStack(alignment: .leading, spacing: 6) {
                Text(field.summaryLine)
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
                    page.toggleNote(field.path)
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
                                    page.setFieldValue(field, defVal, explicit: true)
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
                inputControl(value: effectiveVal, editable: fieldEditable)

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
                                page.removeField(field.path, configured: runtime?.configured == true)
                            }
                            .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                        }
                        if change != nil {
                            Button("撤销修改") {
                                page.undoField(field.path)
                            }
                            .buttonStyle(LinearButtonStyle(variant: .ghost, compact: true))
                        }
                    }
                }

                ForEach(issues) { iss in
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
    private func inputControl(value: JSONValue?, editable: Bool) -> some View {
        if field.type == "boolean" || field.type == "bool" {
            let b = value?.boolValue ?? false
            HStack(spacing: 8) {
                LinearSwitch(isOn: b, disabled: !editable, label: field.path) {
                    page.setFieldValue(field, .bool(!b))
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
                        page.setFieldValue(field, .string(opt))
                    }
                }
            )
        } else if field.type == "array" || field.type == "object" {
            let rawText = change?.rawStructuredText ?? LightYAML.stringify(value)
            ConfigStructuredEditorView(textValue: rawText, editable: editable) { txt in
                page.setStructuredText(field, txt)
            }
        } else {
            let str = change?.rawScalarText ?? scalarString(value)
            let isSecret = field.sensitive && !isRevealed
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
                onToggleSecret: { page.toggleReveal(field.path) },
                onTextChange: { page.setScalarText(field, $0) }
            )
        }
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
