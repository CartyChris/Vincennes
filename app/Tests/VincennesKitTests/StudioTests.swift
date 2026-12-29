import XCTest
@testable import VincennesKit

@MainActor
final class StudioTests: XCTestCase {
    private func ready() async throws -> Studio {
        let studio = Studio(bridge: try practiceBridge(), practice: true)
        await studio.start()
        XCTAssertTrue(studio.isPractice)
        XCTAssertTrue(studio.hasKey)
        XCTAssertFalse(studio.models("text").isEmpty)
        return studio
    }

    func testChatStreamsToTheEnd() async throws {
        let studio = try await ready()
        let sent = await studio.send("Say hello")
        XCTAssertTrue(sent)
        await eventually(20, "answer finishes") { studio.chat?.messages.last?.status == "done" }
        XCTAssertEqual(studio.chat?.messages.count, 2)
        XCTAssertFalse(studio.chat?.messages.last?.text.isEmpty ?? true)
        XCTAssertEqual(studio.chats.count, 1)
    }

    /// Write, test in a real web view, repair from the real report, pass.
    func testBuildRunRepairsItself() async throws {
        let studio = try await ready()
        let model = try XCTUnwrap(studio.models("text").first(where: \.usesTools)?.id)
        studio.startRun(["type": "build", "goal": "Build a page with a counter", "model": .string(model)])
        await eventually(90, "run ends") { studio.run.map { !$0.isActive } ?? false }
        let run = try XCTUnwrap(studio.run)
        XCTAssertEqual(run.status, "done", run.reason ?? "")
        let id = try XCTUnwrap(run.artifact)
        let artifact: Artifact = try await studio.bridge!.call("artifact.get", ["id": .string(id)])
        XCTAssertGreaterThan(artifact.versions.count, 1, "The first version has a real fault, so it must have been repaired")
        XCTAssertEqual(artifact.versions.first?.report?.passed, false)
        XCTAssertEqual(artifact.currentReport?.passed, true)
    }

    /// The person sends and copies; the studio writes, tests and writes the fix.
    func testRelayGoesFromFaultToFix() async throws {
        let studio = try await ready()
        studio.startRelay(goal: "A tide clock")
        await eventually(5, "relay starts") { studio.relay?.state == "ready" }
        studio.captureForRelay("```html\n\(Tour.sample)\n```")
        await eventually(40, "a repair message is written") { studio.relay?.state == "ready" && studio.relay?.round == 2 }
        XCTAssertTrue(studio.relay?.currentStep?.title.hasPrefix("Repair") ?? false)
        studio.captureForRelay(Tour.sample.replacingOccurrences(of: "\"tide\"", with: "\"t\""))
        await eventually(40, "relay ends") { studio.relay?.state == "done" }
    }

    func testSettingsAndErrorsReachThePerson() async throws {
        let studio = try await ready()
        studio.change(["daily_limit_usd": 3])
        await eventually(5, "setting") { studio.settings.dailyLimitUsd == 3 }
        studio.change(["home_url": "https://evil.example/"])
        await eventually(5, "refusal") { studio.notice?.isError == true }
        XCTAssertEqual(studio.settings.homeUrl, "https://venice.ai/")
    }

    /// S4 on a real Mac: the key goes to the Keychain and comes back out only as "present".
    func testKeychainRoundTrip() async throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let bridge = try CoreBridge(.init(dataDirectory: folder))
        let before: KeyStatus = try await bridge.call("key.status")
        try XCTSkipIf(before.present, "A real key is saved on this Mac, and a test must not replace it.")
        let sentinel = "SENTINEL-\(UUID().uuidString)"
        let saved: KeyStatus = try await bridge.call("key.set", ["key": .string(sentinel)])
        XCTAssertTrue(saved.present)
        for name in try FileManager.default.subpathsOfDirectory(atPath: folder.path) {
            let data = (try? Data(contentsOf: folder.appendingPathComponent(name))) ?? Data()
            XCTAssertNil(data.range(of: Data(sentinel.utf8)), "The key is in \(name)")
        }
        let cleared: KeyStatus = try await bridge.call("key.clear")
        XCTAssertFalse(cleared.present)
    }

    func testMarkdownBlocks() {
        let blocks = MarkdownText.parse("# Title\nText\nmore\n\n- one\n  - two\n1. first\n\n````md\n```js\nx\n```\n````\n> q\n\n| a | b |\n|---|---|\n| 1 | 2 |\n---\n```html\n<p>open")
        XCTAssertEqual(blocks, [
            .heading(1, "Title"), .paragraph("Text\nmore"), .item(0, "•", "one"), .item(1, "•", "two"), .item(0, "1.", "first"),
            .code("md", "```js\nx\n```"), .quote("q"), .table([["a", "b"], ["1", "2"]]), .rule, .code("html", "<p>open"),
        ])
        XCTAssertNil(MarkdownText.inline("[x](javascript:alert(1))").runs.first { $0.link != nil })
        XCTAssertNotNil(MarkdownText.inline("[x](https://example.com)").runs.first { $0.link != nil })
    }
}
