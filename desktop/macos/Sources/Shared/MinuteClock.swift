import SwiftUI

private struct CurrentMinuteKey: EnvironmentKey {
    static let defaultValue: Date? = nil
}

extension EnvironmentValues {
    /// The minute a `minuteClock()` above last announced; nil without one.
    var currentMinute: Date? {
        get { self[CurrentMinuteKey.self] }
        set { self[CurrentMinuteKey.self] = newValue }
    }
}

private struct MinuteClock: ViewModifier {
    func body(content: Content) -> some View {
        TimelineView(.everyMinute) { context in
            content.environment(\.currentMinute, context.date)
        }
    }
}

extension View {
    /// One clock for a whole page: each minute only the views that read `currentMinute` draw themselves again.
    func minuteClock() -> some View {
        modifier(MinuteClock())
    }
}
