import CVincennes
import Foundation

public struct CoreFailure: Error, Codable, Equatable, LocalizedError, Sendable {
    public var code: String
    public var message: String
    public var hint: String?
    public var retryAfterS: Int?

    public var errorDescription: String? { message }
    public var recoverySuggestion: String? { hint }

    static let unavailable = CoreFailure(
        code: "internal",
        message: "The studio couldn't start, but the Venice site still works.",
        hint: "Quit and reopen Vincennes. If that doesn't help, check that your disk has free space."
    )
    static func unreadable(_ what: String) -> CoreFailure {
        CoreFailure(code: "internal", message: "Vincennes got an answer it couldn't read (\(what)).", hint: nil)
    }
}

struct LabPage: Sendable {
    var status: Int
    var mime: String
    var csp: String
    var body: Data
}

/// The one place that touches the C interface.
public final class CoreBridge: @unchecked Sendable {
    public struct Options: Sendable {
        public var dataDirectory: URL
        public var practice = false
        public var memorySecrets = false
        public init(dataDirectory: URL, practice: Bool = false, memorySecrets: Bool = false) {
            self.dataDirectory = dataDirectory
            self.practice = practice
            self.memorySecrets = memorySecrets
        }
    }

    private struct Envelope: Decodable {
        var ok: Bool
        var error: CoreFailure?
    }
    private struct Payload<T: Decodable>: Decodable { var value: T }
    private struct EventHead: Decodable {
        var event: String
        var op: String?
        var error: CoreFailure?
    }

    /// Lets a late event find out that its bridge is gone instead of keeping it alive.
    private final class Hook: @unchecked Sendable { weak var bridge: CoreBridge? }

    private var core: OpaquePointer?
    private let hook = Hook()
    private let lock = NSLock()
    private var waiting: [String: CheckedContinuation<Data, Error>] = [:]
    private let queue = DispatchQueue(label: "vincennes.core.calls", attributes: .concurrent)

    /// Every event except answers to `callAsync`, in order, on the main thread.
    @MainActor public var onEvent: ((String, Data) -> Void)?

    static let decoder: JSONDecoder = {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return decoder
    }()

    public init(_ options: Options) throws {
        let config: JSONValue = [
            "data_dir": .string(options.dataDirectory.path),
            "practice": .bool(options.practice),
            "memory_secrets": .bool(options.memorySecrets),
        ]
        let text = String(decoding: try JSONEncoder().encode(config), as: UTF8.self)
        let context = Unmanaged.passRetained(hook).toOpaque()
        core = text.withCString { pointer in
            vc_new(pointer, { context, bytes, length in
                guard let context, let bytes else { return }
                let data = Data(bytes: bytes, count: length)
                Unmanaged<Hook>.fromOpaque(context).takeUnretainedValue().bridge?.received(data)
            }, context)
        }
        hook.bridge = self
        guard core != nil else {
            Unmanaged.passUnretained(hook).release()
            throw CoreFailure.unavailable
        }
    }

    deinit {
        guard let core else { return }
        // Elsewhere, because the last reference can go away inside a callback, which vc_free waits for.
        let hook = hook
        DispatchQueue.global().async {
            vc_free(core)
            Unmanaged.passUnretained(hook).release()
        }
    }

    /// Saves what is in flight. Call when the app quits; every later call fails cleanly.
    public func shutDown() {
        queue.sync(flags: .barrier) {
            guard let core else { return }
            self.core = nil
            vc_free(core)
            Unmanaged.passUnretained(hook).release()
        }
    }

    private func received(_ data: Data) {
        guard let head = try? Self.decoder.decode(EventHead.self, from: data) else { return }
        if head.event == "op.done" || head.event == "op.failed", let op = head.op {
            lock.lock()
            let continuation = waiting.removeValue(forKey: op)
            lock.unlock()
            if head.event == "op.done" { continuation?.resume(returning: data) }
            else { continuation?.resume(throwing: head.error ?? .unreadable("error")) }
            return
        }
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated { self?.onEvent?(head.event, data) }
        }
    }

    private func raw(_ command: String, _ arguments: JSONValue, op: String?) throws -> Data {
        guard let core else { throw CoreFailure.unavailable }
        var request: [String: JSONValue] = ["cmd": .string(command), "args": arguments]
        if let op { request["op"] = .string(op) }
        let text = String(decoding: try JSONEncoder().encode(request), as: UTF8.self)
        guard let answer = text.withCString({ vc_call(core, $0) }) else { throw CoreFailure.unavailable }
        defer { vc_string_free(answer) }
        let data = Data(bytes: answer, count: strlen(answer))
        let envelope = try Self.decoder.decode(Envelope.self, from: data)
        guard envelope.ok else { throw envelope.error ?? .unreadable(command) }
        return data
    }

    private static func value<T: Decodable>(_ type: T.Type, in data: Data, _ command: String) throws -> T {
        do { return try decoder.decode(Payload<T>.self, from: data).value }
        catch { throw CoreFailure.unreadable(command) }
    }

    /// For answers that take microseconds, such as `nav.decide`.
    public func callNow<T: Decodable>(_ command: String, _ arguments: JSONValue = [:], as type: T.Type = T.self) throws -> T {
        try Self.value(type, in: raw(command, arguments, op: nil), command)
    }

    /// Commands that answer at once.
    public func call<T: Decodable & Sendable>(_ command: String, _ arguments: JSONValue = [:], as type: T.Type = T.self) async throws -> T {
        try await withCheckedThrowingContinuation { continuation in
            queue.async {
                continuation.resume(with: Result { try self.callNow(command, arguments, as: type) })
            }
        }
    }

    public func run(_ command: String, _ arguments: JSONValue = [:]) async throws {
        let _: JSONValue = try await call(command, arguments)
    }

    /// Commands marked async in the protocol: the answer arrives later as an event.
    public func callAsync<T: Decodable & Sendable>(_ command: String, _ arguments: JSONValue = [:], as type: T.Type = T.self) async throws -> T {
        let op = UUID().uuidString
        let data: Data = try await withCheckedThrowingContinuation { continuation in
            lock.lock()
            waiting[op] = continuation
            lock.unlock()
            queue.async {
                do { _ = try self.raw(command, arguments, op: op) }
                catch {
                    self.lock.lock()
                    let unclaimed = self.waiting.removeValue(forKey: op)
                    self.lock.unlock()
                    unclaimed?.resume(throwing: error)
                }
            }
        }
        return try Self.value(type, in: data, command)
    }

    func labFetch(session: String, path: String) -> LabPage? {
        guard let core else { return nil }
        var response = VcResponse()
        guard vc_lab_fetch(core, session, path, &response) else { return nil }
        defer { vc_response_free(&response) }
        return LabPage(
            status: Int(response.status),
            mime: response.mime.map { String(cString: $0) } ?? "application/octet-stream",
            csp: response.csp.map { String(cString: $0) } ?? "default-src 'none'",
            body: response.body.map { Data(bytes: $0, count: response.body_len) } ?? Data()
        )
    }
}
