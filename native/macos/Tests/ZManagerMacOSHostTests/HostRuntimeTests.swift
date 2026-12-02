import AppKit
import Foundation
import Testing
@testable import ZManagerMacOSHost
import ZManagerGenerated
import ZManagerMacOSShared

private final class CallbackState: @unchecked Sendable {
    var payload: Data?
}

private func callback(bytes: UnsafePointer<UInt8>?, count: Int, context: UnsafeMutableRawPointer?) {
    guard let context else { return }
    let state = Unmanaged<CallbackState>.fromOpaque(context).takeUnretainedValue()
    state.payload = bytes.map { Data(bytes: $0, count: count) }
}

private func promiseWriteCallback(
    _: UnsafePointer<UInt8>?, _: Int,
    _: UnsafePointer<UInt8>?, _: Int,
    _: UnsafeMutableRawPointer?
) -> Int32 { 0 }

private func promiseOutcomeCallback(_: Int32, _: UnsafeMutableRawPointer?) {}
private func promiseReleaseCallback(_: UnsafeMutableRawPointer?) {}

@Test func promiseDropWaitsForAllFilePromisesAfterDragEnds() {
    final class State: @unchecked Sendable { var outcomes: [Int32] = [] }
    let state = State()
    let coordinator = PromiseDragCompletionCoordinator(promiseCount: 2) { state.outcomes.append($0) }

    coordinator.draggingEnded(operation: .copy)
    #expect(state.outcomes.isEmpty)
    coordinator.promiseFinished()
    #expect(state.outcomes.isEmpty)
    coordinator.promiseFinished()
    #expect(state.outcomes == [0])
    coordinator.promiseFinished()
    #expect(state.outcomes == [0])
}

@Test func cancelledPromiseDragCompletesBeforeFilePromisesFinish() {
    final class State: @unchecked Sendable { var outcomes: [Int32] = [] }
    let state = State()
    let coordinator = PromiseDragCompletionCoordinator(promiseCount: 2) { state.outcomes.append($0) }

    coordinator.draggingEnded(operation: [])
    #expect(state.outcomes == [1])
    coordinator.promiseFinished()
    coordinator.promiseFinished()
    #expect(state.outcomes == [1])
}

@Test @MainActor func promiseProviderWriteCompletesBeforeDroppedOutcome() throws {
    final class State: @unchecked Sendable {
        var outcomes: [Int32] = []
        var completionError: Error?
    }
    let state = State()
    let coordinator = PromiseDragCompletionCoordinator(promiseCount: 1) { state.outcomes.append($0) }
    let destination = FileManager.default.temporaryDirectory
        .appending(path: "zmanager-native-promise-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: destination.deletingLastPathComponent(), withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: destination) }

    final class OrderingState: @unchecked Sendable {
        var completionHandlerReturned = false
        var completionRan = false
    }
    let ordering = OrderingState()
    let writer = FilePromiseStreamWriter(promisedName: "entry.txt") { url in
        try Data("streamed".utf8).write(to: url)
    } completion: {
        ordering.completionRan = ordering.completionHandlerReturned
    }
    let provider = NSFilePromiseProvider(fileType: "public.data", delegate: writer)
    coordinator.draggingEnded(operation: .copy)
    writer.filePromiseProvider(provider, writePromiseTo: destination) { error in
        state.completionError = error
        ordering.completionHandlerReturned = true
    }

    #expect(state.outcomes.isEmpty)
    #expect(ordering.completionRan)
    coordinator.promiseFinished()
    #expect(state.completionError == nil)
    #expect(state.outcomes == [0])
    #expect(try String(contentsOf: destination, encoding: .utf8) == "streamed")
}

@Test @MainActor func hostStartsReportsRuntimeReadinessAndShutsDown() throws {
    let state = CallbackState()
    let context = Unmanaged.passUnretained(state).toOpaque()
    #expect(zmanagerMacOSHostStart(callback, context) == 0)
    #expect(zmanagerMacOSHostIsRunning())
    let payload = try #require(state.payload)
    let readiness = try #require(
        JSONSerialization.jsonObject(with: payload) as? [String: Any]
    )
    #expect(readiness["kind"] as? String == "hostStarted")
    #expect(readiness["mainThread"] as? Bool == true)
    #expect(readiness["appGroupAvailable"] is Bool)
    #expect(zmanagerMacOSHostStart(callback, context) == 2)
    zmanagerMacOSHostShutdown()
    #expect(!zmanagerMacOSHostIsRunning())
    #expect(zmanagerMacOSHostStart(nil, nil) == MacOSFFIErrorMapping.invalidPayload)
}

@Test func nativeEventsAreVersionedTypedAndBounded() throws {
    let data = try NativeHostEventEncoder.encode(
        kind: .openPaths,
        payload: ["paths": ["/tmp/demo.zip"]],
        eventID: "event-1234567890",
        timestampUnixMs: 42
    )
    let object = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
    #expect(object["version"] as? Int == 1)
    #expect(object["eventId"] as? String == "event-1234567890")
    #expect(object["kind"] as? String == "openPaths")
    #expect(object["timestampUnixMs"] as? Int == 42)
    let payload = try #require(object["payload"] as? [String: Any])
    #expect(payload["paths"] as? [String] == ["/tmp/demo.zip"])
    #expect(data.count < 1_048_576)
}

@Test func urlRoutingKeepsAuthenticationSecretsOutOfCallbacks() throws {
    let valid = try #require(URL(string:
        "tzap://auth/callback?state=state-1234567890&result=completed&handoff_code=handoff-code-1234567890"
    ))
    #expect(NativeHostEventEncoder.hostedAuthPayload(from: valid)?["handoffCode"] as? String
        == "handoff-code-1234567890")
    #expect(NativeHostEventEncoder.hostedAuthPayload(from: valid)?["state"] as? String
        == "state-1234567890")
    #expect(NativeHostEventEncoder.hostedAuthPayload(from: valid)?["callbackUrl"] as? String
        == "tzap://auth/callback")

    let serverCallback = try #require(URL(string: "tzap://auth/callback?state=state-1234567890&handoff_code=handoff-code-1234567890"))
    #expect(NativeHostEventEncoder.hostedAuthPayload(from: serverCallback)?["result"] as? String == "completed")
    #expect(NativeHostEventEncoder.hostedAuthPayload(from: serverCallback)?["handoffCode"] as? String == "handoff-code-1234567890")

    let cancelled = try #require(URL(string: "tzap://auth/callback?state=state-1234567890&result=cancelled&handoff_code=handoff-code-1234567890"))
    #expect(NativeHostEventEncoder.hostedAuthPayload(from: cancelled)?["handoffCode"] == nil)
    let secret = try #require(URL(string:
        "tzap://auth/callback?state=state-1234567890&result=completed&handoff_code=handoff-code-1234567890&code=secret"
    ))
    #expect(NativeHostEventEncoder.hostedAuthPayload(from: secret) == nil)

    let shell = try #require(URL(string:
        "zmanager://shell-request/abcdefghijklmnopqrstuv"
    ))
    #expect(NativeHostEventEncoder.shellActionToken(from: shell)
        == "abcdefghijklmnopqrstuv")
}

@Test func urlRoutingRejectsBoundaryAndMalformedValues() throws {
    let shortState = String(repeating: "a", count: 15)
    let longState = String(repeating: "a", count: 257)
    let invalidState = "state.with punctuation"
    let invalidResult = "zmanager://auth-callback?state=state-1234567890&result=unknown"
    let duplicateResult = "tzap://auth/callback?state=state-1234567890&result=completed&result=cancelled&handoff_code=handoff-code-1234567890"

    for value in [shortState, longState, invalidState] {
        let url = try #require(URL(string:
            "tzap://auth/callback?state=\(value)&result=completed&handoff_code=handoff-code-1234567890"
        ))
        #expect(NativeHostEventEncoder.hostedAuthPayload(from: url) == nil)
    }
    #expect(NativeHostEventEncoder.hostedAuthPayload(from: try #require(URL(string: invalidResult))) == nil)
    #expect(NativeHostEventEncoder.hostedAuthPayload(from: try #require(URL(string: duplicateResult))) == nil)

    let validMinimum = try #require(URL(string:
        "zmanager://shell-request/abcdefghijklmnopqrstuv"
    ))
    let validMaximum = try #require(URL(string:
        "zmanager://shell-request/\(String(repeating: "a", count: 128))"
    ))
    let tooShort = try #require(URL(string: "zmanager://shell-request/abcdefghijklmnopqrstu"))
    let tooLong = try #require(URL(string:
        "zmanager://shell-request/\(String(repeating: "a", count: 129))"
    ))
    let illegal = try #require(URL(string:
        "zmanager://shell-request/abcdefghijklmnopqrstuv/extra"
    ))

    #expect(NativeHostEventEncoder.shellActionToken(from: validMinimum) != nil)
    #expect(NativeHostEventEncoder.shellActionToken(from: validMaximum) != nil)
    #expect(NativeHostEventEncoder.shellActionToken(from: tooShort) == nil)
    #expect(NativeHostEventEncoder.shellActionToken(from: tooLong) == nil)
    #expect(NativeHostEventEncoder.shellActionToken(from: illegal) == nil)
}

@Test @MainActor func lifecycleFiltersInvalidPathsAndEmitsExactlyOneEvent() throws {
    var delivered: [Data] = []
    let lifecycle = NativeHostLifecycle { delivered.append($0) }
    lifecycle.emitOpenPaths(["", "https://example.com/archive.zip", "/tmp/demo.zip"])
    #expect(delivered.count == 1)
    let object = try #require(JSONSerialization.jsonObject(with: delivered[0]) as? [String: Any])
    #expect(object["kind"] as? String == "openPaths")
    let payload = try #require(object["payload"] as? [String: Any])
    #expect(payload["paths"] as? [String] == ["/tmp/demo.zip"])
}

@Test @MainActor func openDocumentsDecodesLocalURLsAndPlainPaths() throws {
    var delivered: [Data] = []
    let lifecycle = NativeHostLifecycle { delivered.append($0) }
    let event = NSAppleEventDescriptor(
        eventClass: AEEventClass(kCoreEventClass),
        eventID: AEEventID(kAEOpenDocuments),
        targetDescriptor: nil,
        returnID: AEReturnID(kAutoGenerateReturnID),
        transactionID: AETransactionID(kAnyTransactionID)
    )
    let files = NSAppleEventDescriptor.list()
    files.insert(NSAppleEventDescriptor(fileURL: URL(fileURLWithPath: "/tmp/a b.zip")), at: 1)
    files.insert(NSAppleEventDescriptor(string: "file:///tmp/c%20d.zip"), at: 2)
    files.insert(NSAppleEventDescriptor(string: "file://remote.invalid/tmp/remote.zip"), at: 3)
    files.insert(NSAppleEventDescriptor(string: "/tmp/plain.zip"), at: 4)
    event.setParam(files, forKeyword: AEKeyword(keyDirectObject))

    lifecycle.handleOpenDocuments(event, withReplyEvent: NSAppleEventDescriptor())
    let data = try #require(delivered.first)
    let object = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
    let payload = try #require(object["payload"] as? [String: Any])
    #expect(payload["paths"] as? [String] == ["/tmp/a b.zip", "/tmp/c d.zip", "/tmp/plain.zip"])
}

@Test @MainActor func lifecycleRejectsOversizedEventsWithoutPartialDelivery() {
    var delivered: [Data] = []
    let lifecycle = NativeHostLifecycle { delivered.append($0) }
    lifecycle.emit(
        kind: .openPaths,
        payload: ["paths": [String(repeating: "x", count: MacOSFFILimits.maxRequestBytes)]]
    )
    #expect(delivered.isEmpty)
}

@Test @MainActor func servicePasteboardMapsToOneTypedShellActionRequest() throws {
    let root = FileManager.default.temporaryDirectory
        .appending(path: "zmanager-service-\(UUID().uuidString)")
    try Data("service".utf8).write(to: root)
    defer { try? FileManager.default.removeItem(at: root) }
    var delivered: [Data] = []
    let lifecycle = NativeHostLifecycle { delivered.append($0) }
    let pasteboard = NSPasteboard.withUniqueName()
    pasteboard.clearContents()
    #expect(pasteboard.writeObjects([root as NSURL]))
    var serviceError: NSString?
    withUnsafeMutablePointer(to: &serviceError) { error in
        lifecycle.performZManagerService(
            pasteboard,
            userData: "compress",
            error: AutoreleasingUnsafeMutablePointer(error)
        )
    }
    #expect(serviceError == nil)
    #expect(delivered.count == 1)
    let object = try #require(
        JSONSerialization.jsonObject(with: delivered[0]) as? [String: Any]
    )
    #expect(object["kind"] as? String == "shellActionRequest")
    let payload = try #require(object["payload"] as? [String: Any])
    let request = try #require(payload["request"] as? [String: Any])
    #expect(request["kind"] as? String == "compress")
    #expect(request["paths"] as? [String] == [root.path])
}

@Test @MainActor func nativeIconOperationReturnsBatchedPngDataURLs() throws {
    let requests = try JSONSerialization.data(withJSONObject: [[
        "key": "folder", "path": FileManager.default.temporaryDirectory.path, "isDirectory": true,
    ]])
    let state = CallbackState()
    let context = Unmanaged.passUnretained(state).toOpaque()
    let status = requests.withUnsafeBytes { bytes in
        zmanagerMacOSSystemFileIcons(
            bytes.bindMemory(to: UInt8.self).baseAddress,
            bytes.count,
            callback,
            context
        )
    }
    #expect(status == 0)
    let data = try #require(state.payload)
    let rows = try #require(JSONSerialization.jsonObject(with: data) as? [[String: Any]])
    #expect(rows.count == 1)
    #expect(rows[0]["key"] as? String == "folder")
    #expect((rows[0]["dataUrl"] as? String)?.hasPrefix("data:image/png;base64,") == true)
}

@Test @MainActor func nativeIconOperationRejectsMalformedInputAndHandlesUnknownTypes() throws {
    let state = CallbackState()
    let context = Unmanaged.passUnretained(state).toOpaque()
    #expect(zmanagerMacOSSystemFileIcons(nil, 0, callback, context) != MacOSFFIErrorMapping.success)
    #expect(state.payload == nil)

    let malformed = Data("not-json".utf8)
    #expect(malformed.withUnsafeBytes { bytes in
        zmanagerMacOSSystemFileIcons(
            bytes.bindMemory(to: UInt8.self).baseAddress,
            bytes.count,
            callback,
            context
        )
    } != MacOSFFIErrorMapping.success)
    #expect(state.payload == nil)

    let requests = try JSONSerialization.data(withJSONObject: [
        ["key": "unknown", "path": ".zmanager-unknown-extension", "isDirectory": false],
        ["key": "empty", "path": "", "isDirectory": false],
    ])
    let status = requests.withUnsafeBytes { bytes in
        zmanagerMacOSSystemFileIcons(
            bytes.bindMemory(to: UInt8.self).baseAddress,
            bytes.count,
            callback,
            context
        )
    }
    #expect(status == MacOSFFIErrorMapping.success)
    let payload = try #require(state.payload)
    let rows = try #require(JSONSerialization.jsonObject(with: payload) as? [[String: Any]])
    #expect(rows.count == 2)
    #expect((rows[0]["dataUrl"] as? String)?.hasPrefix("data:image/png;base64,") == true)
    #expect(rows[1]["dataUrl"] == nil)
}

@Test @MainActor func nativeDefaultHandlerStatusReturnsTypedLaunchServicesRows() throws {
    let request = try JSONSerialization.data(withJSONObject: [
        "action": "status",
        "extensions": ["zip"],
        "bundleId": ZManagerConstants.mainBundleIdentifier,
    ])
    let state = CallbackState()
    let context = Unmanaged.passUnretained(state).toOpaque()
    let status = request.withUnsafeBytes { bytes in
        zmanagerMacOSDefaultHandlers(
            bytes.bindMemory(to: UInt8.self).baseAddress,
            bytes.count,
            callback,
            context
        )
    }
    #expect(status == 0)
    let data = try #require(state.payload)
    let rows = try #require(JSONSerialization.jsonObject(with: data) as? [[String: Any]])
    #expect(rows.count == 1)
    #expect(rows[0]["fileExtension"] as? String == "zip")
    #expect(rows[0]["contentType"] as? String != nil)
    #expect(rows[0]["isCurrentApplication"] as? Bool != nil)
}

@Test @MainActor func nativeDefaultHandlerRejectsInvalidContractsWithoutCallingBack() {
    let state = CallbackState()
    let context = Unmanaged.passUnretained(state).toOpaque()
    let invalidRequests: [Data] = [
        Data(),
        Data("not-json".utf8),
        Data("{\"action\":\"status\",\"extensions\":[],\"bundleId\":\"org.example.App\"}".utf8),
        Data("{\"action\":\"status\",\"extensions\":[\"bad.ext!\"],\"bundleId\":\"org.example.App\"}".utf8),
        Data("{\"action\":\"unknown\",\"extensions\":[\"zip\"],\"bundleId\":\"org.example.App\"}".utf8),
    ]

    for request in invalidRequests {
        state.payload = nil
        let status = request.withUnsafeBytes { bytes in
            zmanagerMacOSDefaultHandlers(
                bytes.bindMemory(to: UInt8.self).baseAddress,
                bytes.count,
                callback,
                context
            )
        }
        #expect(status == MacOSFFIErrorMapping.invalidPayload)
        #expect(state.payload == nil)
    }
}

@Test @MainActor func nativeShellActionConsumeUsesSecureAppGroupInterfaceOnce() throws {
    let root = FileManager.default.temporaryDirectory
        .appending(path: "zmanager-native-shell-\(UUID().uuidString)")
    defer {
        unsetenv("ZMANAGER_MACOS_APP_GROUP_REQUEST_DIR")
        try? FileManager.default.removeItem(at: root)
    }
    #expect(setenv("ZMANAGER_MACOS_APP_GROUP_REQUEST_DIR", root.path, 1) == 0)
    let token = "abcdefghijklmnopqrstuv"
    let request = Data("{\"version\":1,\"action\":\"compress\",\"paths\":[\"/tmp/demo\"]}".utf8)
    try AppGroupRequestInbox(directory: root).writeFromExtension(data: request, token: token)
    let state = CallbackState()
    let status = Data(token.utf8).withUnsafeBytes { bytes in
        zmanagerMacOSConsumeShellActionRequest(
            bytes.bindMemory(to: UInt8.self).baseAddress,
            bytes.count,
            callback,
            Unmanaged.passUnretained(state).toOpaque()
        )
    }
    #expect(status == 0)
    #expect(state.payload == request)
    let replay = Data(token.utf8).withUnsafeBytes { bytes in
        zmanagerMacOSConsumeShellActionRequest(
            bytes.bindMemory(to: UInt8.self).baseAddress,
            bytes.count,
            callback,
            Unmanaged.passUnretained(state).toOpaque()
        )
    }
    #expect(replay != 0)
}

@Test func nativeShellActionConsumeRejectsInvalidTokenBeforeFilesystemAccess() {
    let state = CallbackState()
    let invalidToken = Data("../not-a-token".utf8)
    let status = invalidToken.withUnsafeBytes { bytes in
        zmanagerMacOSConsumeShellActionRequest(
            bytes.bindMemory(to: UInt8.self).baseAddress,
            bytes.count,
            callback,
            Unmanaged.passUnretained(state).toOpaque()
        )
    }
    #expect(status == MacOSFFIErrorMapping.systemError)
    #expect(state.payload != nil)
    if let payload = state.payload,
       let details = try? JSONSerialization.jsonObject(with: payload) as? [String: String] {
        #expect(details["errorMessage"] == "invalidToken")
        #expect(details["correlationId"]?.isEmpty == false)
        #expect(details.values.allSatisfy { !$0.contains("../not-a-token") })
    } else {
        Issue.record("invalid-token failures should return structured, secret-free diagnostics")
    }
}

@Test @MainActor func nativePromiseDragRejectsMalformedRequestsBeforeTouchingAppKit() {
    #expect(zmanagerMacOSStartPromiseDrag(
        nil,
        nil,
        0,
        nil,
        0,
        promiseWriteCallback,
        promiseOutcomeCallback,
        promiseReleaseCallback,
        nil
    ) == MacOSFFIErrorMapping.invalidPayload)
}
