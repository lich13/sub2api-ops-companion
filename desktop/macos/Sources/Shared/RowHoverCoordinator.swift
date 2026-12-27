import Foundation

/// Lights up one row of a table whose rows are split over several stacks: every part of the row under
/// the pointer is told, and no other view is rebuilt.
@MainActor
final class RowHoverCoordinator {
    private struct Listener {
        let token: UUID
        let setHovered: (Bool) -> Void
    }

    private var hoveredRowId: Int?
    private var listeners: [Int: [Listener]] = [:]

    func register(rowId: Int, setHovered: @escaping (Bool) -> Void) -> UUID {
        let token = UUID()
        listeners[rowId, default: []].append(Listener(token: token, setHovered: setHovered))
        setHovered(hoveredRowId == rowId)
        return token
    }

    func unregister(rowId: Int, token: UUID?) {
        guard let token else { return }
        listeners[rowId]?.removeAll { $0.token == token }
        if listeners[rowId]?.isEmpty == true {
            listeners.removeValue(forKey: rowId)
        }
    }

    func setHover(rowId: Int, hovering: Bool) {
        let next: Int? = hovering ? rowId : (hoveredRowId == rowId ? nil : hoveredRowId)
        guard next != hoveredRowId else { return }
        let prev = hoveredRowId
        hoveredRowId = next
        if let prev, let prevListeners = listeners[prev] {
            for item in prevListeners { item.setHovered(false) }
        }
        if let next, let nextListeners = listeners[next] {
            for item in nextListeners { item.setHovered(true) }
        }
    }
}
