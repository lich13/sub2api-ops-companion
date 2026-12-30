import SwiftUI

/// What an action came to, in the main window and in the quick panel alike.
struct ToastBannerView: View {
    let store: AppStore

    var body: some View {
        HStack(spacing: 10) {
            Text(store.toast)
                .font(DS.fontCompact)
                .foregroundStyle(DS.ink)
                .lineLimit(3)
            LinearIconButton(systemName: "xmark", label: "关闭提示", size: 11, boxSize: 24) {
                store.toast = ""
            }
        }
        .padding(.leading, 14)
        .padding(.trailing, 6)
        .padding(.vertical, 6)
        .linearSurface(.popover, radius: DS.cardRadius, background: DS.surface)
    }
}
