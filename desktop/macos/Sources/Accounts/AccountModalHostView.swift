import SwiftUI

public enum AccountModalDestination: Equatable, Sendable {
    case addAccount
    case keyQuotaSettings(Account?)
    case templates(Account?)
    case batchTemplates([Account])
    case testConnection(Account)
    case modelTest(Account)
    case modelDetection(Account)
    case keepalive(Account)
    case reauthorize(Account)
    case accountSettings(Account, AccountSettingsTab)
    case deleteAccounts([Account])
    case batchCredits([Account])
    case batchProxy([Account])
}

extension AccountModalDestination {
    /// Single-account dialogs read the live snapshot so a submit carries the current versions;
    /// batch dialogs keep the accounts and versions they were opened with.
    public func refreshed(from accountById: [Int: Account]) -> AccountModalDestination {
        func live(_ account: Account) -> Account { accountById[account.id] ?? account }
        switch self {
        case .templates(let target): return .templates(target.map(live))
        case .testConnection(let acc): return .testConnection(live(acc))
        case .modelTest(let acc): return .modelTest(live(acc))
        case .modelDetection(let acc): return .modelDetection(live(acc))
        case .keepalive(let acc): return .keepalive(live(acc))
        case .reauthorize(let acc): return .reauthorize(live(acc))
        case .accountSettings(let acc, let tab): return .accountSettings(live(acc), tab)
        case .addAccount, .keyQuotaSettings, .batchTemplates, .deleteAccounts, .batchCredits, .batchProxy:
            return self
        }
    }
}

public struct AccountModalHostView: View {
    @Bindable public var store: AppStore
    public let destination: AccountModalDestination
    public let onDeletedIds: (Set<Int>) -> Void
    public let onClose: () -> Void
    @State private var backdropGuard = ModalBackdropGuard()

    public init(
        store: AppStore,
        destination: AccountModalDestination,
        onDeletedIds: @escaping (Set<Int>) -> Void = { _ in },
        onClose: @escaping () -> Void
    ) {
        self.store = store
        self.destination = destination
        self.onDeletedIds = onDeletedIds
        self.onClose = onClose
    }

    public var body: some View {
        ZStack {
            DS.backdrop
                .ignoresSafeArea()
                .onTapGesture {
                    backdropGuard.attemptDismiss(defaultClose: onClose)
                }

            modalDestinationView
                .id(destinationKey)
                .environment(\.modalBackdropGuard, backdropGuard)
        }
    }

    private var destinationKey: String {
        switch destination {
        case .addAccount: return "addAccount"
        case .keyQuotaSettings(let target): return "keyQuota-\(target?.id ?? 0)"
        case .templates(let target): return "templates-\(target?.id ?? 0)"
        case .batchTemplates(let accs): return "batchTemplates-\(accs.map(\.id))"
        case .testConnection(let acc): return "testConnection-\(acc.id)"
        case .modelTest(let acc): return "modelTest-\(acc.id)"
        case .modelDetection(let acc): return "modelDetection-\(acc.id)"
        case .keepalive(let acc): return "keepalive-\(acc.id)"
        case .reauthorize(let acc): return "reauthorize-\(acc.id)"
        case .accountSettings(let acc, let tab): return "accountSettings-\(acc.id)-\(tab)"
        case .deleteAccounts(let accs): return "deleteAccounts-\(accs.map(\.id))"
        case .batchCredits(let accs): return "batchCredits-\(accs.map(\.id))"
        case .batchProxy(let accs): return "batchProxy-\(accs.map(\.id))"
        }
    }

    @ViewBuilder
    private var modalDestinationView: some View {
        switch destination.refreshed(from: store.accountById) {
        case .addAccount:
            AccountCreationSheet(store: store, onClose: onClose)
        case .keyQuotaSettings(let target):
            KeyQuotaSettingsSheet(store: store, targetAccount: target, onClose: onClose)
        case .templates(let target):
            AccountTemplatesSheet(store: store, targetAccount: target, onClose: onClose)
        case .batchTemplates(let accs):
            AccountTemplatesSheet(store: store, targetAccount: nil, targetAccounts: accs, onClose: onClose)
        case .testConnection(let acc):
            TestDialogSheet(account: acc, store: store, onClose: onClose)
        case .modelTest(let acc):
            ModelTestSheet(account: acc, store: store, onClose: onClose)
        case .modelDetection(let acc):
            ModelDetectionSheet(account: acc, store: store, onClose: onClose)
        case .keepalive(let acc):
            KeepaliveSheet(account: acc, store: store, onClose: onClose)
        case .reauthorize(let acc):
            ReauthorizeAccountSheet(account: acc, store: store, onClose: onClose)
        case .accountSettings(let acc, let tab):
            AccountSettingsSheet(account: acc, store: store, initialTab: tab, onClose: onClose)
        case .deleteAccounts(let accs):
            DeleteAccountsSheet(accounts: accs, store: store, onDeleted: onDeletedIds, onClose: onClose)
        case .batchCredits(let accs):
            ResetCreditsSheet(accounts: accs, store: store, onClose: onClose)
        case .batchProxy(let accs):
            ProxyBatchSheet(accounts: accs, store: store, onClose: onClose)
        }
    }
}
