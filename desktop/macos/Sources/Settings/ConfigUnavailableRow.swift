import SwiftUI

/// Stands in for a config form until its section of `/config` has been read.
struct ConfigUnavailableRow: View {
    var store: AppStore

    var body: some View {
        HStack(spacing: 8) {
            if store.configLoading {
                Text("正在读取配置…")
                    .font(DS.fontCompact)
                    .foregroundStyle(DS.muted)
            } else {
                Text(store.configError.isEmpty ? "配置尚未读取" : store.configError)
                    .font(DS.fontCompact)
                    .foregroundStyle(store.configError.isEmpty ? DS.muted : DS.bad)
                Button("重试") {
                    Task { await store.reloadConfig() }
                }
                .buttonStyle(LinearButtonStyle(variant: .secondary, compact: true))
                .disabled(!store.state.online)
            }
            Spacer()
        }
        .padding(.top, 14)
    }
}
