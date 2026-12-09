import CoreGraphics

public struct PanelBlurLifecycle: Sendable {
    public private(set) var generation: UInt64 = 0
    public private(set) var focused: Bool = false
    public var showing: Bool = false

    public init() {}

    public mutating func show(focused: Bool) {
        generation &+= 1
        self.focused = focused
        self.showing = false
    }

    public mutating func focus() {
        generation &+= 1
        self.focused = true
    }

    public mutating func blur() -> UInt64? {
        guard focused && !showing else { return nil }
        focused = false
        return generation
    }

    public func canHide(generation: UInt64) -> Bool {
        generation == self.generation && !focused && !showing
    }
}

public enum PanelGeometry {
    /// Computes the AppKit screen-space frame (origin bottom-left) for the 420pt quick panel,
    /// clamping both width/height (`128...520pt`) and position within `visibleFrame` with 8pt margin.
    public static func panelFrame(
        anchorBottomRight: CGPoint,
        visibleFrame: CGRect,
        contentHeight: CGFloat
    ) -> CGRect {
        let maxW = max(1, visibleFrame.width - 16)
        let maxH = max(1, visibleFrame.height - 16)
        let width = min(DS.quickPanelWidth, maxW)
        let clampedContent = min(max(contentHeight.rounded(.up), DS.quickPanelMinHeight), DS.quickPanelMaxHeight)
        let height = min(clampedContent, maxH)

        let minX = visibleFrame.minX + 8
        let maxX = max(minX, visibleFrame.maxX - width - 8)
        let originX = min(max(anchorBottomRight.x - width + 20, minX), maxX)

        // Position 6pt below the status item bottom edge, clamped inside visibleFrame
        let minY = visibleFrame.minY + 8
        let maxY = max(minY, visibleFrame.maxY - height - 8)
        let originY = min(max(anchorBottomRight.y - height - 6, minY), maxY)

        return CGRect(x: originX.rounded(), y: originY.rounded(), width: width.rounded(), height: height.rounded())
    }

    /// Computes initial centered main window frame (`1310×860` clamped to `visibleFrame` minus 24pt margin).
    public static func mainWindowFrame(visibleFrame: CGRect) -> CGRect {
        let width = min(1310, max(1, visibleFrame.width - 24))
        let height = min(860, max(1, visibleFrame.height - 24))
        let originX = visibleFrame.minX + ((visibleFrame.width - width) / 2.0).rounded()
        let originY = visibleFrame.minY + ((visibleFrame.height - height) / 2.0).rounded()
        return CGRect(x: originX, y: originY, width: width, height: height)
    }
}
