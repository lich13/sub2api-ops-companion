import SwiftUI

private struct ConditionalPriorityDragModifier: ViewModifier {
    let enabled: Bool
    let payload: String

    @ViewBuilder
    func body(content: Content) -> some View {
        if enabled {
            content.draggable(payload)
        } else {
            content
        }
    }
}

/// Arrow keys on a focused grip move the account one slot back or forward.
private struct PriorityGripKeys: ViewModifier {
    let enabled: Bool
    let name: String
    let onStep: (Int) -> Void

    func body(content: Content) -> some View {
        content
            .focusable(enabled)
            .onKeyPress(keys: [.upArrow, .downArrow, .leftArrow, .rightArrow]) { press in
                guard enabled else { return .ignored }
                onStep(press.key == .upArrow || press.key == .leftArrow ? -1 : 1)
                return .handled
            }
            .accessibilityLabel("拖动 \(name)")
    }
}

extension PrioritiesPageView {
    @ViewBuilder
    func singleLaneRow(
        platform: String,
        priority: Int,
        slotIndex: Int,
        slot: PrioritySlot,
        totalSlots: Int,
        byId: [Int: PriorityAccount],
        liveById: [Int: Account],
        editing: Bool
    ) -> some View {
        if let accId = slot.id, let acc = byId[accId] {
            PrioritySingleRowView(
                platform: platform,
                priority: priority,
                slotIndex: slotIndex,
                slot: slot,
                totalSlots: totalSlots,
                acc: acc,
                live: liveById[acc.id],
                store: store,
                editing: editing,
                onMove: { draggedId, targetIdx in
                    moveItem(platform: platform, id: draggedId, targetIndex: targetIdx)
                }
            )
            .equatable()
        }
    }

    @ViewBuilder
    func parallelSlotCard(
        platform: String,
        slotIndex: Int,
        slot: PrioritySlot,
        totalSlots: Int,
        byId: [Int: PriorityAccount],
        liveById: [Int: Account],
        editing: Bool
    ) -> some View {
        if let accId = slot.id, let acc = byId[accId] {
            if !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !matchesQuery(acc) {
                DS.clear.frame(height: 0)
            } else {
                PriorityParallelCardView(
                    platform: platform,
                    slotIndex: slotIndex,
                    slot: slot,
                    totalSlots: totalSlots,
                    acc: acc,
                    live: liveById[acc.id],
                    store: store,
                    editing: editing,
                    onMove: { draggedId, targetIdx in
                        moveItem(platform: platform, id: draggedId, targetIndex: targetIdx)
                    }
                )
                .equatable()
            }
        } else {
            PriorityEmptySlotView(
                platform: platform,
                slotIndex: slotIndex,
                editing: editing,
                onDropAccount: { draggedId in
                    moveItem(platform: platform, id: draggedId, targetIndex: slotIndex)
                }
            )
        }
    }

    func groupLanes(slots: [PrioritySlot]) -> [(priority: Int, slots: [(index: Int, slot: PrioritySlot)])] {
        var order: [Int] = []
        var map: [Int: [(index: Int, slot: PrioritySlot)]] = [:]
        for (idx, s) in slots.enumerated() {
            if map[s.priority] == nil { order.append(s.priority) }
            map[s.priority, default: []].append((idx, s))
        }
        return order.map { ($0, map[$0] ?? []) }
    }

    func matchesQuery(_ acc: PriorityAccount) -> Bool {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return q.isEmpty || "\(acc.name) #\(acc.id)".lowercased().contains(q)
    }
}

private struct PrioritySingleRowView: View, Equatable {
    let platform: String
    let priority: Int
    let slotIndex: Int
    let slot: PrioritySlot
    let totalSlots: Int
    let acc: PriorityAccount
    let live: Account?
    @Bindable var store: AppStore
    let editing: Bool
    let onMove: (Int, Int) -> Bool

    @State private var hovered: Bool = false
    @State private var isDropTarget: Bool = false

    nonisolated static func == (a: Self, b: Self) -> Bool {
        a.platform == b.platform && a.priority == b.priority && a.slotIndex == b.slotIndex && a.slot == b.slot
            && a.totalSlots == b.totalSlots && a.acc == b.acc && a.live == b.live && a.editing == b.editing
    }

    private var isSchedulable: Bool { live.map(store.shownSchedulable) ?? acc.schedulable }
    private var changed: Bool { acc.priority != slot.priority }
    private var warningText: String? { PriorityDraftLogic.accountHint(acc, live: live) }

    var body: some View {
        HStack(alignment: .center, spacing: 10) {
            HStack(alignment: .center, spacing: 10) {
                Text("\(priority)")
                    .font(DS.fontCompact)
                    .monospacedDigit()
                    .foregroundStyle(DS.muted)
                    .frame(width: 20, alignment: .trailing)

                SixDotGripIcon(color: hovered && editing && acc.editable ? DS.ink : DS.muted)
                    .modifier(PriorityGripKeys(enabled: editing && acc.editable, name: acc.name) { step in
                        _ = onMove(acc.id, slotIndex + step)
                    })

                VStack(alignment: .leading, spacing: 4) {
                    Text(acc.name)
                        .font(DS.fontBodySemibold)
                        .foregroundStyle(DS.ink)
                        .lineLimit(2)

                    HStack(spacing: 8) {
                        Text("#\(acc.id)")
                            .font(DS.fontPriorityMeta).monospacedDigit()
                        Text(PlatformMeta.typeLabel(acc.type, full: true))
                            .font(DS.fontPriorityMeta)
                    }
                    .foregroundStyle(DS.muted)

                    if let warningText {
                        Text(warningText)
                            .font(DS.fontPriorityMeta)
                            .foregroundStyle(DS.warn)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                VStack(alignment: .trailing, spacing: 3) {
                    HStack(spacing: 8) {
                        Text("当前")
                            .foregroundStyle(DS.muted)
                        Text("\(acc.priority)")
                            .monospacedDigit()
                            .foregroundStyle(DS.ink)
                            .frame(minWidth: 20, alignment: .trailing)
                    }
                    HStack(spacing: 8) {
                        Text("目标")
                            .foregroundStyle(changed ? DS.accent : DS.muted)
                        Text("\(slot.priority)")
                            .font(changed ? DS.fontCompactSemibold : DS.fontCompact)
                            .monospacedDigit()
                            .foregroundStyle(changed ? DS.accent : DS.muted)
                            .frame(minWidth: 20, alignment: .trailing)
                    }
                }
                .font(DS.fontCompact)
            }
            .contentShape(Rectangle())
            .modifier(ConditionalPriorityDragModifier(enabled: editing && acc.editable, payload: "\(platform):\(acc.id)"))

            VStack(spacing: 2) {
                LinearIconButton(
                    systemName: "arrow.up",
                    label: "上移 \(acc.name)",
                    size: 11,
                    boxSize: 22,
                    disabled: !editing || !acc.editable || slotIndex == 0
                ) {
                    _ = onMove(acc.id, slotIndex - 1)
                }
                LinearIconButton(
                    systemName: "arrow.down",
                    label: "下移 \(acc.name)",
                    size: 11,
                    boxSize: 22,
                    disabled: !editing || !acc.editable || slotIndex >= totalSlots - 1
                ) {
                    _ = onMove(acc.id, slotIndex + 1)
                }
            }

            LinearSwitch(
                isOn: isSchedulable,
                disabled: !store.state.online || live == nil,
                busy: store.isScheduleBusy(acc.id),
                label: "\(acc.name) 调度"
            ) {
                if let live {
                    Task { await store.toggleSchedulable(live) }
                }
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .frame(minHeight: 62)
        .background(isDropTarget ? DS.accentBg.opacity(0.4) : (hovered ? DS.rowHover : DS.clear))
        .overlay(alignment: .top) {
            if isDropTarget {
                Rectangle().fill(DS.accent).frame(height: 2)
            }
        }
        .onHover { hovered = $0 }
        .dropDestination(for: String.self) { items, _ in
            guard editing,
                  let raw = items.first, raw.hasPrefix("\(platform):"),
                  let draggedId = Int(raw.dropFirst(platform.count + 1))
            else { return false }
            return onMove(draggedId, slotIndex)
        } isTargeted: { targeted in
            isDropTarget = editing && targeted
        }
    }
}

private struct PriorityParallelCardView: View, Equatable {
    let platform: String
    let slotIndex: Int
    let slot: PrioritySlot
    let totalSlots: Int
    let acc: PriorityAccount
    let live: Account?
    @Bindable var store: AppStore
    let editing: Bool
    let onMove: (Int, Int) -> Bool

    @State private var hovered: Bool = false
    @State private var isDropTarget: Bool = false

    nonisolated static func == (a: Self, b: Self) -> Bool {
        a.platform == b.platform && a.slotIndex == b.slotIndex && a.slot == b.slot
            && a.totalSlots == b.totalSlots && a.acc == b.acc && a.live == b.live && a.editing == b.editing
    }

    private var changed: Bool { acc.priority != slot.priority }
    private var warningText: String? { PriorityDraftLogic.accountHint(acc, live: live) }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .top, spacing: 8) {
                SixDotGripIcon(color: hovered && editing && acc.editable ? DS.ink : DS.muted)
                    .padding(.top, 1)
                    .modifier(PriorityGripKeys(enabled: editing && acc.editable, name: acc.name) { step in
                        _ = onMove(acc.id, slotIndex + step)
                    })

                VStack(alignment: .leading, spacing: 3) {
                    Text(acc.name)
                        .font(DS.fontBodySemibold)
                        .foregroundStyle(DS.ink)
                        .lineLimit(1)
                    HStack(spacing: 6) {
                        Text("#\(acc.id)").font(DS.fontPriorityMeta).monospacedDigit()
                        Text(PlatformMeta.typeLabel(acc.type, full: true)).font(DS.fontPriorityMeta)
                        if let warningText {
                            Text(warningText)
                                .font(DS.fontPriorityMeta)
                                .foregroundStyle(DS.warn)
                                .lineLimit(1)
                        }
                    }
                    .foregroundStyle(DS.muted)
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                VStack(alignment: .trailing, spacing: 2) {
                    HStack(spacing: 4) {
                        Text("当前").foregroundStyle(DS.muted)
                        Text("\(acc.priority)")
                            .monospacedDigit()
                            .foregroundStyle(DS.ink)
                            .frame(minWidth: 16, alignment: .trailing)
                    }
                    HStack(spacing: 4) {
                        Text("目标").foregroundStyle(changed ? DS.accent : DS.muted)
                        Text("\(slot.priority)")
                            .font(changed ? DS.fontCompactSemibold : DS.fontCompact)
                            .monospacedDigit()
                            .foregroundStyle(changed ? DS.accent : DS.muted)
                            .frame(minWidth: 16, alignment: .trailing)
                    }
                }
                .font(DS.fontPriorityMeta)
            }
            .contentShape(Rectangle())
            .modifier(ConditionalPriorityDragModifier(enabled: editing && acc.editable, payload: "\(platform):\(acc.id)"))

            HStack(spacing: 8) {
                if let live {
                    LinearSwitch(
                        isOn: store.shownSchedulable(live),
                        disabled: !store.state.online,
                        busy: store.isScheduleBusy(live.id),
                        compact: true,
                        label: "\(acc.name) 调度"
                    ) {
                        Task { await store.toggleSchedulable(live) }
                    }
                }
                Spacer(minLength: 4)
                HStack(spacing: 2) {
                    LinearIconButton(systemName: "arrow.up", label: "上移 \(acc.name)", size: 10, boxSize: 22, disabled: !editing || !acc.editable || slotIndex == 0) {
                        _ = onMove(acc.id, slotIndex - 1)
                    }
                    LinearIconButton(systemName: "arrow.down", label: "下移 \(acc.name)", size: 10, boxSize: 22, disabled: !editing || !acc.editable || slotIndex >= totalSlots - 1) {
                        _ = onMove(acc.id, slotIndex + 1)
                    }
                }
            }
            .padding(.leading, 22)
        }
        .padding(8)
        .frame(minHeight: 64)
        .background(isDropTarget ? DS.accentBg.opacity(0.45) : (hovered ? DS.hover : DS.surface))
        .overlay(
            RoundedRectangle(cornerRadius: DS.cornerRadius)
                .strokeBorder(
                    isDropTarget || changed ? DS.accent : (hovered ? DS.lineStrong : DS.line),
                    lineWidth: isDropTarget ? 1.5 : 1
                )
        )
        .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
        .onHover { hovered = $0 }
        .dropDestination(for: String.self) { items, _ in
            guard editing,
                  let raw = items.first, raw.hasPrefix("\(platform):"),
                  let draggedId = Int(raw.dropFirst(platform.count + 1))
            else { return false }
            return onMove(draggedId, slotIndex)
        } isTargeted: { targeted in
            isDropTarget = editing && targeted
        }
    }
}

private struct PriorityEmptySlotView: View {
    let platform: String
    let slotIndex: Int
    let editing: Bool
    let onDropAccount: (Int) -> Bool

    @State private var isDropTarget: Bool = false

    var body: some View {
        HStack {
            Spacer()
            Image(systemName: "plus")
                .font(DS.iconFont(12))
                .foregroundStyle(isDropTarget ? DS.accent : DS.muted)
            Spacer()
        }
        .frame(minHeight: 64)
        .background(isDropTarget ? DS.accentBg.opacity(0.5) : DS.surfaceSubtle)
        .overlay(
            RoundedRectangle(cornerRadius: DS.cornerRadius)
                .strokeBorder(
                    isDropTarget ? DS.accent : DS.line,
                    style: StrokeStyle(lineWidth: isDropTarget ? 1.5 : 1, dash: [4, 3])
                )
        )
        .clipShape(RoundedRectangle(cornerRadius: DS.cornerRadius))
        .dropDestination(for: String.self) { items, _ in
            guard editing,
                  let raw = items.first, raw.hasPrefix("\(platform):"),
                  let draggedId = Int(raw.dropFirst(platform.count + 1))
            else { return false }
            return onDropAccount(draggedId)
        } isTargeted: { targeted in
            isDropTarget = editing && targeted
        }
    }
}
