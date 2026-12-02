import Foundation
import ZManagerMacOSShared

final class ExtensionLogger: @unchecked Sendable {
    static let shared = ExtensionLogger()
    private let logURL: URL?
    private let lock = NSLock()
    private var sequence = 0
    private let maximumLogBytes: UInt64 = 4 * 1_024 * 1_024

    init() {
        if let override = ProcessInfo.processInfo.environment["ZMANAGER_MACOS_APP_GROUP_REQUEST_DIR"] {
            logURL = URL(fileURLWithPath: override).appendingPathComponent("zmanager-extension.log")
        } else if let groupURL = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: ZManagerConstants.appGroupIdentifier) {
            logURL = groupURL.appendingPathComponent("zmanager-extension.log")
        } else {
            logURL = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first?.appendingPathComponent("zmanager-extension.log")
        }
    }

    func log(_ message: String) {
        lock.lock()
        appendLineLocked("[\(ISO8601DateFormatter().string(from: Date()))] \(message)")
        lock.unlock()
    }

    func record(
        _ name: String,
        level: String = "info",
        fields: [String: String]
    ) {
        lock.lock()
        sequence += 1
        let entry: [String: Any] = [
            "timestamp": ISO8601DateFormatter().string(from: Date()),
            "processId": ProcessInfo.processInfo.processIdentifier,
            "sequence": sequence,
            "level": level,
            "scope": "finderContextMenu",
            "name": name,
            "fields": fields.mapValues(sanitized),
        ]
        let data = (try? JSONSerialization.data(withJSONObject: entry, options: [.sortedKeys])) ?? Data("{}".utf8)
        appendLineLocked(String(decoding: data, as: UTF8.self))
        lock.unlock()
    }

    private func sanitized(_ value: String) -> String {
        value.replacingOccurrences(of: NSHomeDirectory(), with: "<home>")
    }

    private func appendLineLocked(_ line: String) {
        guard let logURL = logURL else { return }
        guard let data = (line + "\n").data(using: .utf8) else { return }
        if let attributes = try? FileManager.default.attributesOfItem(atPath: logURL.path),
           let currentSize = attributes[.size] as? NSNumber,
           currentSize.uint64Value + UInt64(data.count) > maximumLogBytes {
            let previousURL = logURL.deletingLastPathComponent().appendingPathComponent("zmanager-extension.previous.log")
            try? FileManager.default.removeItem(at: previousURL)
            try? FileManager.default.moveItem(at: logURL, to: previousURL)
        }
        if FileManager.default.fileExists(atPath: logURL.path) {
            if let handle = try? FileHandle(forWritingTo: logURL) {
                handle.seekToEndOfFile()
                handle.write(data)
                handle.closeFile()
            }
        } else {
            try? data.write(to: logURL)
        }
    }
}
