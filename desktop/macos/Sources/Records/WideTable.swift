import AppKit
import SwiftUI

/// The widths a `WideTable` hands to its header and rows.
struct WideTableMetrics: Equatable {
    /// What is visible of the table without scrolling sideways.
    let paneWidth: CGFloat
    /// The whole table, header line included.
    let tableWidth: CGFloat
    /// The rows, which end before a scroller that is always shown.
    let rowWidth: CGFloat

    init(paneWidth: CGFloat, minRowWidth: CGFloat, scrollerWidth: CGFloat) {
        self.paneWidth = paneWidth
        tableWidth = max(minRowWidth + scrollerWidth, paneWidth)
        rowWidth = tableWidth - scrollerWidth
    }

    var scrollsSideways: Bool { tableWidth > paneWidth + 0.5 }

    /// Zero for scrollers that float over the content.
    @MainActor static var scrollerWidth: CGFloat {
        NSScroller.preferredScrollerStyle == .legacy
            ? NSScroller.scrollerWidth(for: .regular, scrollerStyle: .legacy)
            : 0
    }
}

/// A table whose header and rows scroll sideways as one piece while only the rows scroll down. A lazy
/// stack skips the rows out of sight only when nothing but the vertical scroll view is around it: with
/// a horizontal one in between it builds them all.
struct WideTable<Content: View>: View {
    let minRowWidth: CGFloat
    /// The header and the `WideTableRows`, or what stands in for them.
    @ViewBuilder let content: (WideTableMetrics) -> Content

    @State private var scroll = WideTableScroll()
    @State private var scrollerWidth = WideTableMetrics.scrollerWidth

    var body: some View {
        GeometryReader { pane in
            let metrics = WideTableMetrics(
                paneWidth: pane.size.width,
                minRowWidth: minRowWidth,
                scrollerWidth: scrollerWidth
            )
            let table = VStack(spacing: 0) { content(metrics) }
                .frame(width: metrics.tableWidth)
                .frame(maxHeight: .infinity, alignment: .top)
                .environment(scroll)
            if metrics.scrollsSideways {
                ScrollView(.horizontal) {
                    table.onGeometryChange(for: CGFloat.self) { $0.sidewaysOffset } action: { scroll.x = $0 }
                }
                .focusEffectDisabled()
            } else {
                table
            }
        }
        // Connecting a mouse can turn floating scrollers into ones that are always shown.
        .onReceive(NotificationCenter.default.publisher(for: NSScroller.preferredScrollerStyleDidChangeNotification)) { _ in
            scrollerWidth = WideTableMetrics.scrollerWidth
        }
    }
}

/// The part of a `WideTable` that scrolls down.
struct WideTableRows<Content: View>: View {
    let metrics: WideTableMetrics
    @ViewBuilder let content: () -> Content

    var body: some View {
        ScrollView(.vertical) {
            content()
                .frame(width: metrics.rowWidth)
                // Rows too few to scroll show no scroller and would be centered in the space left for it.
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .modifier(ScrollerAtPaneEdge(metrics: metrics))
        .focusEffectDisabled()
    }
}

/// How far the table is scrolled sideways. Only `ScrollerAtPaneEdge` follows it, so that no row is
/// evaluated again while it changes.
@MainActor
@Observable
private final class WideTableScroll {
    var x: CGFloat = 0
}

/// The vertical scroll view is as wide as the table; this moves its scroller to where the pane ends.
private struct ScrollerAtPaneEdge: ViewModifier {
    let metrics: WideTableMetrics
    @Environment(WideTableScroll.self) private var scroll

    func body(content: Content) -> some View {
        content.contentMargins(
            .trailing,
            metrics.scrollsSideways ? max(0, metrics.tableWidth - metrics.paneWidth - scroll.x) : 0,
            for: .scrollIndicators
        )
    }
}

private extension GeometryProxy {
    var sidewaysOffset: CGFloat { max(0, -frame(in: .scrollView(axis: .horizontal)).minX) }
}

extension View {
    /// Keeps a view that starts at the left edge of a `WideTable` there while the rest scrolls
    /// sideways. It moves when drawn, without evaluating the view again.
    func heldAtPaneEdge(_ metrics: WideTableMetrics) -> some View {
        let held = metrics.scrollsSideways
        return visualEffect { content, geometry in
            content.offset(x: held ? geometry.sidewaysOffset : 0)
        }
        .zIndex(1)
    }

    /// Centers a view in the visible part of a `WideTable` wherever that is scrolled to.
    func centeredInPane(_ metrics: WideTableMetrics) -> some View {
        frame(width: min(metrics.paneWidth, metrics.rowWidth))
            .heldAtPaneEdge(metrics)
            .frame(width: metrics.rowWidth, alignment: .leading)
    }
}
