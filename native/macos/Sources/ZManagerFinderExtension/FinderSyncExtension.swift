import AppKit
import FinderSync
import OSLog
import ZManagerFinderExtensionSupport
import ZManagerGenerated
import ZManagerMacOSShared

@objc(ZManagerFinderSync)
public final class ZManagerFinderSync: FIFinderSync {
    private let logger = Logger(
        subsystem: "org.tzap-org.zmanager.finder-extension",
        category: "shellAction"
    )
    private lazy var transportState: FinderRequestTransportState = {
        if let override = ProcessInfo.processInfo.environment["ZMANAGER_MACOS_APP_GROUP_REQUEST_DIR"] {
            return .available(
                FinderRequestTransport(
                    inbox: AppGroupRequestInbox(
                        directory: URL(filePath: override, directoryHint: .isDirectory)
                    )
                ) { NSWorkspace.shared.open($0) }
            )
        }
        return FinderRequestTransport.applicationGroup()
    }()

    public override init() {
        super.init()
        FIFinderSyncController.default().directoryURLs = Self.homeDirectoryURLs
    }

    /// The set of directories the Finder Sync extension monitors for context
    /// menus. Scoping to the user's real home directory (resolved via
    /// `getpwuid` to avoid sandbox container redirection) ensures FIFinderSync
    /// grants implicit access to selected items within these directories,
    /// eliminating TCC permission prompts.
    ///
    /// Matches the approach used by zmanager-gui.
    private static var homeDirectoryURLs: Set<URL> {
        let home: URL
        if let passwd = getpwuid(getuid()),
           let dir = passwd.pointee.pw_dir {
            let path = FileManager.default.string(
                withFileSystemRepresentation: dir,
                length: strlen(dir)
            )
            home = URL(fileURLWithPath: path, isDirectory: true)
        } else {
            home = FileManager.default.homeDirectoryForCurrentUser
        }
        return [home]
    }

    public override func menu(for menuKind: FIMenuKind) -> NSMenu? {
        if menuKind == .contextualMenuForContainer,
           let target = FIFinderSyncController.default().targetedURL(),
           let test = try? FinderConnectionTest.applicationGroup(),
           let token = try? test.pendingToken(in: target) {
            let menu = NSMenu(title: "")
            let item = NSMenuItem(
                title: NSLocalizedString("finder.testConnection", tableName: "FinderActions", bundle: .main, value: "Test ZManager Connection", comment: ""),
                action: #selector(testConnection(_:)), keyEquivalent: ""
            )
            item.target = self
            item.representedObject = token
            menu.addItem(item)
            return menu
        }
        ExtensionLogger.shared.record("menuEvaluationStarted", fields: [
            "menuKind": menuKind == .contextualMenuForContainer ? "container" : "selection",
        ])
        guard case .available = transportState else {
            record(stage: "menuUnavailable", action: nil, selectionCount: 0, errorCode: "appGroupUnavailable")
            return nil
        }
        let controller = FIFinderSyncController.default()
        var urls = controller.selectedItemURLs() ?? []
        let usingTargetedURL: Bool
        if urls.isEmpty, let target = controller.targetedURL(), menuKind == .contextualMenuForContainer {
            urls = [target]
            usingTargetedURL = true
        } else {
            usingTargetedURL = false
        }
        let items = urls.compactMap { url -> FinderSelectionItem? in
            guard url.isFileURL else { return nil }
            // Determine isDirectory without touching the filesystem.
            // FIFinderSync URLs are not treated as user-selected by the
            // sandbox (rdar://42874694), so resourceValues(forKeys:)
            // triggers a TCC permission prompt on every right-click.
            let isDir: Bool
            if usingTargetedURL {
                // targetedURL() always returns a directory
                isDir = true
            } else {
                isDir = FinderMenuBuilder.isDirectoryByPath(url)
            }
            return FinderSelectionItem(url: url, isDirectory: isDir)
        }
        let context: FinderMenuContext = menuKind == .contextualMenuForContainer
            ? .container
            : .selection
        let actions = FinderMenuBuilder.actions(for: items, context: context) {
            NSLocalizedString($0, tableName: "FinderActions", bundle: .main, comment: "")
        }
        guard !actions.isEmpty else {
            ExtensionLogger.shared.record("menuNotShown", fields: [
                "menuKind": menuKind == .contextualMenuForContainer ? "container" : "selection",
                "selectionCount": String(items.count),
                "reason": "noMatchingActions",
            ])
            return nil
        }
        ExtensionLogger.shared.record("menuShown", fields: [
            "menuKind": menuKind == .contextualMenuForContainer ? "container" : "selection",
            "selectionCount": String(items.count),
            "directoryCount": String(items.filter(\.isDirectory).count),
            "actionIds": actions.map(\.id.rawValue).joined(separator: ","),
            "actionLabels": actions.map(\.title).joined(separator: " | "),
        ])
        let submenu = NSMenu(title: "ZManager")
        for action in actions {
            let item = NSMenuItem(title: action.title, action: #selector(runAction(_:)), keyEquivalent: "")
            item.target = self
            if let index = ShellActionPolicy.all.firstIndex(where: { $0.id == action.id }) {
                item.tag = index
            }
            item.representedObject = ["paths": urls.map(\.path)]
            submenu.addItem(item)
        }
        let menu = NSMenu(title: "")
        let containerItem = NSMenuItem(title: "ZManager", action: nil, keyEquivalent: "")
        containerItem.submenu = submenu
        menu.addItem(containerItem)
        return menu
    }

    @objc private func testConnection(_ sender: NSMenuItem) {
        let provider = Bundle.main.bundleURL.deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent().resolvingSymlinksInPath()
        guard provider.pathExtension == "app",
              let token = sender.representedObject as? String,
              let test = try? FinderConnectionTest.applicationGroup(),
              let callback = URL(string: "zmanager://shell-request/\(token)"),
              (try? test.claim(token: token, provider: provider.path)) == true
        else { return }
        if !NSWorkspace.shared.open(callback) { try? test.fail(token: token) }
    }

    @objc private func runAction(_ sender: NSMenuItem) {
        ExtensionLogger.shared.log("runAction invoked")
        let index = sender.tag
        guard index >= 0 && index < ShellActionPolicy.all.count else {
            ExtensionLogger.shared.record("actionRejected", level: "error", fields: [
                "reason": "invalidMenuTag",
                "menuTag": String(index),
                "errorStack": Thread.callStackSymbols.joined(separator: "\n"),
            ])
            return
        }
        let action = ShellActionPolicy.all[index].id
        ExtensionLogger.shared.record("itemSelected", fields: [
            "action": action.rawValue,
            "label": sender.title,
            "selectionCount": String((sender.representedObject as? [String: [String]])?["paths"]?.count ?? 0),
        ])
        
        let controller = FIFinderSyncController.default()
        var urls = controller.selectedItemURLs() ?? []
        if urls.isEmpty, let target = controller.targetedURL() {
            urls = [target]
        }
        
        guard !urls.isEmpty else {
            ExtensionLogger.shared.record("actionRejected", level: "error", fields: [
                "action": action.rawValue,
                "reason": "selectionUnavailable",
                "errorStack": Thread.callStackSymbols.joined(separator: "\n"),
            ])
            return
        }
        guard case let .available(transport) = transportState else {
            record(
                stage: "transportUnavailable",
                action: action.rawValue,
                selectionCount: urls.count,
                errorCode: "appGroupUnavailable"
            )
            return
        }
        record(stage: "invoked", action: action.rawValue, selectionCount: urls.count)
        do {
            let correlationId = try transport.send(action: action, urls: urls)
            record(stage: "callbackOpened", action: action.rawValue, selectionCount: urls.count, correlationId: correlationId)
        } catch {
            record(
                stage: "deliveryFailed",
                action: action.rawValue,
                selectionCount: urls.count,
                errorCode: error.code,
                errorName: String(describing: type(of: error)),
                errorMessage: String(describing: error),
                errorStack: Thread.callStackSymbols.joined(separator: "\n")
            )

        }
    }

    private func record(
        stage: String,
        action: String?,
        selectionCount: Int,
        correlationId: String? = nil,
        errorCode: String? = nil,
        errorName: String? = nil,
        errorMessage: String? = nil,
        errorStack: String? = nil
    ) {
        let msg: String
        if let errorCode {
            msg = "stage=\(stage) action=\(action ?? "none") selectionCount=\(selectionCount) errorCode=\(errorCode)"
            logger.error(
                "stage=\(stage, privacy: .public) action=\(action ?? "none", privacy: .public) selectionCount=\(selectionCount, privacy: .public) errorCode=\(errorCode, privacy: .public)"
            )
        } else {
            msg = "stage=\(stage) action=\(action ?? "none") selectionCount=\(selectionCount) errorCode=none"
            logger.notice(
                "stage=\(stage, privacy: .public) action=\(action ?? "none", privacy: .public) selectionCount=\(selectionCount, privacy: .public) errorCode=none"
            )
        }
        ExtensionLogger.shared.log(msg)
        var fields = [
            "stage": stage,
            "action": action ?? "none",
            "selectionCount": String(selectionCount),
            "errorCode": errorCode ?? "none",
        ]
        if let correlationId { fields["correlationId"] = correlationId }
        if let errorName { fields["errorName"] = errorName }
        if let errorMessage { fields["errorMessage"] = errorMessage }
        if let errorStack { fields["errorStack"] = errorStack }
        ExtensionLogger.shared.record(
            "actionStage",
            level: errorCode == nil ? "info" : "error",
            fields: fields
        )
    }
}
