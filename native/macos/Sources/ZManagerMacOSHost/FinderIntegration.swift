import AppKit
import Foundation
import Security
import ZManagerGenerated
import ZManagerMacOSShared

private struct FinderIntegrationRequest: Decodable {
    let action: String
    let token: String?
}

private struct FinderHostStatus: Encodable {
    let thisCopy: String?
    let defaultHandler: String?
    let handlerState: String
    let otherCopies: [String]
    let sandboxed: Bool
    let test: FinderConnectionTest.Result?

    static let callback = URL(string: "zmanager://shell-request/finder-handler-lookup")!

    static func read() -> Self {
        let workspace = NSWorkspace.shared
        let bundle = Bundle.main.bundleURL.resolvingSymlinksInPath()
        let thisCopy = bundle.pathExtension == "app" ? bundle.path : nil
        let handler = workspace.urlForApplication(toOpen: callback)?.resolvingSymlinksInPath()
        let verified = handler.flatMap { url in
            Bundle(url: url)?.bundleIdentifier == ZManagerConstants.mainBundleIdentifier ? url.path : nil
        }
        let paths = workspace.urlsForApplications(toOpen: callback)
            .map { $0.resolvingSymlinksInPath() }
            .filter { $0.path != thisCopy && Bundle(url: $0)?.bundleIdentifier == ZManagerConstants.mainBundleIdentifier }
            .map(\.path)
        var sandboxed = true
        if let task = SecTaskCreateFromSelf(kCFAllocatorDefault) {
            sandboxed = SecTaskCopyValueForEntitlement(task, "com.apple.security.app-sandbox" as CFString, nil) as? Bool == true
        }
        return Self(
            thisCopy: thisCopy,
            defaultHandler: verified,
            handlerState: verified != nil ? "resolved" : handler == nil ? "missing" : "unknown",
            otherCopies: Set(paths).sorted(),
            sandboxed: sandboxed,
            test: try? FinderConnectionTest.applicationGroup().result()
        )
    }
}

@_cdecl("zmanager_macos_finder_integration")
public func zmanagerMacOSFinderIntegration(
    _ bytes: UnsafePointer<UInt8>?,
    _ count: Int,
    _ callback: ZManagerHostCallback?,
    _ context: UnsafeMutableRawPointer?
) -> Int32 {
    guard let bytes, count > 0, count <= 1024, let callback,
          let request = try? JSONDecoder().decode(FinderIntegrationRequest.self, from: Data(bytes: bytes, count: count))
    else { return MacOSFFIErrorMapping.invalidPayload }
    do {
        let response: Data
        switch request.action {
        case "status":
            response = try JSONEncoder().encode(FinderHostStatus.read())
        case "startTest":
            let test = try FinderConnectionTest.applicationGroup()
            let session = try test.start(defaultHandler: FinderHostStatus.read().defaultHandler)
            if !NSWorkspace.shared.open(test.folder) {
                guard session.created else { return MacOSFFIErrorMapping.systemError }
                try test.fail(token: session.token)
            }
            response = try JSONEncoder().encode(FinderHostStatus.read())
        case "acknowledge":
            guard let token = request.token, token.hasPrefix(FinderConnectionTest.tokenPrefix)
            else { return MacOSFFIErrorMapping.invalidPayload }
            let receiver = Bundle.main.bundleURL.resolvingSymlinksInPath().path
            response = try JSONEncoder().encode(FinderConnectionTest.applicationGroup().acknowledge(token: token, receiver: receiver))
        default:
            return MacOSFFIErrorMapping.invalidPayload
        }
        response.withUnsafeBytes { buffer in
            callback(buffer.bindMemory(to: UInt8.self).baseAddress, buffer.count, context)
        }
        return 0
    } catch {
        return MacOSFFIErrorMapping.systemError
    }
}
