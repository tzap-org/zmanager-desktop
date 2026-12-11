import Darwin
import Foundation

/// A single short-lived, group-owned diagnostic. An extension can claim the
/// test once, and only the host receiving that callback can acknowledge it.
public struct FinderConnectionTest: Sendable {
    public struct Result: Encodable, Sendable {
        public let state: String
        public let defaultHandler: String?
        public let provider: String?
        public let receiver: String?
    }

    private struct Session: Codable {
        let token: String
        let expiresAt: Date
        let defaultHandler: String?
        var provider: String?
        var receiver: String?
        var failed = false

        func result(now: Date) -> Result {
            let state = receiver != nil ? "received" : failed ? "failed" : now < expiresAt ? "pending" : "timeout"
            return Result(state: state, defaultHandler: defaultHandler, provider: provider, receiver: receiver)
        }
    }

    public static let tokenPrefix = "finder-test-"
    public let folder: URL
    private let directory: URL
    private var sessionURL: URL { directory.appending(path: "session.json") }

    public init(directory: URL) {
        self.directory = directory
        self.folder = directory.appending(path: "Finder Connection Test", directoryHint: .isDirectory)
    }

    public static func applicationGroup() throws -> Self {
        let group = try AppGroupRequestInbox.applicationGroup().directory.deletingLastPathComponent()
        return Self(directory: group.appending(path: "FinderDiagnostics", directoryHint: .isDirectory))
    }

    @discardableResult
    public func start(defaultHandler: String?, now: Date = Date()) throws -> (token: String, created: Bool) {
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        return try locked {
            if let active = try load(), active.result(now: now).state == "pending" { return (active.token, false) }
            let token = Self.tokenPrefix + (try AppGroupRequestInbox.generateToken())
            try save(Session(token: token, expiresAt: now.addingTimeInterval(90), defaultHandler: defaultHandler))
            return (token, true)
        }
    }

    public func result(now: Date = Date()) throws -> Result? {
        guard FileManager.default.fileExists(atPath: directory.path) else { return nil }
        return try locked { try load()?.result(now: now) }
    }

    public func pendingToken(in folder: URL, now: Date = Date()) throws -> String? {
        guard folder.standardizedFileURL.path == self.folder.standardizedFileURL.path,
              FileManager.default.fileExists(atPath: directory.path)
        else { return nil }
        return try locked {
            guard let session = try load(), now < session.expiresAt, session.provider == nil, !session.failed else { return nil }
            return session.token
        }
    }

    public func claim(token: String, provider: String, now: Date = Date()) throws -> Bool {
        try locked {
            guard var session = try load(), session.token == token, now < session.expiresAt,
                  session.provider == nil, !session.failed
            else { return false }
            session.provider = provider
            try save(session)
            return true
        }
    }

    @discardableResult
    public func acknowledge(token: String, receiver: String, now: Date = Date()) throws -> Bool {
        try locked {
            guard var session = try load(), session.token == token, now < session.expiresAt,
                  session.provider != nil, session.receiver == nil, !session.failed
            else { return false }
            session.receiver = receiver
            try save(session)
            return true
        }
    }

    public func fail(token: String) throws {
        try locked {
            guard var session = try load(), session.receiver == nil, session.token == token else { return }
            session.failed = true
            try save(session)
        }
    }

    private func load() throws -> Session? {
        guard FileManager.default.fileExists(atPath: sessionURL.path) else { return nil }
        let data = try Data(contentsOf: sessionURL)
        do {
            return try JSONDecoder().decode(Session.self, from: data)
        } catch is DecodingError {
            // Invalid session data has no active token. A new test can replace it.
            return nil
        }
    }

    private func save(_ session: Session) throws {
        try JSONEncoder().encode(session).write(to: sessionURL, options: .atomic)
    }

    private func locked<T>(_ body: () throws -> T) throws -> T {
        let descriptor = open(directory.appending(path: "session.lock").path, O_CREAT | O_RDWR | O_NOFOLLOW, 0o600)
        guard descriptor >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
        defer { close(descriptor) }
        guard flock(descriptor, LOCK_EX) == 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
        return try body()
    }
}
