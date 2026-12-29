import AppKit
import Network
import WebKit
import XCTest
@testable import VincennesKit

@MainActor
func eventually(_ seconds: Double = 15, _ what: String, file: StaticString = #filePath, line: UInt = #line, _ done: () async -> Bool) async {
    let end = Date().addingTimeInterval(seconds)
    while Date() < end {
        if await done() { return }
        try? await Task.sleep(nanoseconds: 50_000_000)
    }
    XCTFail("Timed out: \(what)", file: file, line: line)
}

func practiceBridge() throws -> CoreBridge {
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent("vincennes-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    return try CoreBridge(.init(dataDirectory: folder, practice: true))
}

/// Counts every TCP connection made to a local port.
final class Listener: @unchecked Sendable {
    private let listener: NWListener
    private let lock = NSLock()
    private var connections = 0
    var count: Int { lock.withLock { connections } }
    private(set) var port: UInt16 = 0

    init() async throws {
        listener = try NWListener(using: .tcp, on: .any)
        listener.newConnectionHandler = { [weak self] connection in
            guard let self else { return }
            lock.withLock { self.connections += 1 }
            connection.start(queue: .global())
            connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { _, _, _, _ in
                connection.send(content: Data("HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 2\r\n\r\nok".utf8), completion: .contentProcessed { _ in connection.cancel() })
            }
        }
        await withCheckedContinuation { (ready: CheckedContinuation<Void, Never>) in
            listener.stateUpdateHandler = { [weak self] state in
                guard case .ready = state, let self else { return }
                port = listener.port?.rawValue ?? 0
                listener.stateUpdateHandler = nil
                ready.resume()
            }
            listener.start(queue: .global())
        }
    }
    deinit { listener.cancel() }
}

@MainActor
func hostInWindow(_ view: NSView) -> NSWindow {
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1000, height: 700), styleMask: [.titled], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    view.frame = window.contentView!.bounds
    window.contentView!.addSubview(view)
    window.makeKeyAndOrderFront(nil)
    return window
}
