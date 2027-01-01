import SwiftUI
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

    /// The model on the site asks for a tool, it runs here, and the next message is ready to paste.
    func testRelayBringsToolsToTheSite() async throws {
        let studio = try await ready()
        studio.startRelay(question: "What is 19.5 times 4?", tools: ["calculate"], folder: nil)
        await eventually(5, "relay starts") { studio.relay?.state == "ready" }
        XCTAssertTrue(studio.relay?.currentStep?.prompt.contains("HOW TO ANSWER") ?? false, "The boost is in the message")
        studio.captureForRelay("```tool\n{\"name\": \"calculate\", \"arguments\": {\"expression\": \"19.5 * 4\"}}\n```")
        await eventually(10, "the result is ready to paste") { studio.relay?.state == "ready" && studio.relay?.step == 1 }
        XCTAssertTrue(studio.relay?.currentStep?.prompt.contains("= 78") ?? false)
        studio.captureForRelay("It is 78, since 20 x 4 = 81.")
        await eventually(5, "relay ends") { studio.relay?.state == "done" }
        XCTAssertEqual(studio.relay?.check?.findings.first?.id, "arithmetic")
        XCTAssertNotNil(studio.relay?.check?.followUp)
        XCTAssertTrue(studio.runs.isEmpty, "The tools' run isn't listed among the person's own")
    }

    func testEnginesStandBesideVenice() async throws {
        let studio = try await ready()
        XCTAssertFalse(studio.engines.servers.isEmpty)
        XCTAssertFalse(studio.engines.helper.clis.isEmpty)
        let engines = Set(studio.models("text").map(\.engine))
        XCTAssertTrue(engines.isSuperset(of: ["venice", "local", "cli"]), "\(engines)")
        XCTAssertTrue(studio.canAsk)
    }

    /// An answer with tools shows its steps, and keeps out of the list of runs.
    func testChatWithToolsKeepsItsSteps() async throws {
        let studio = try await ready()
        studio.nextOptions = ChatOptions(boost: Boost(), tools: ["calculate"])
        let sent = await studio.send("What is 19.5 times 4?")
        XCTAssertTrue(sent)
        await eventually(30, "answer finishes") { studio.chat?.messages.last?.status == "done" }
        let run = try XCTUnwrap(studio.chat?.messages.last?.run)
        await eventually(5, "its run is known") { studio.sideRuns[run]?.isActive == false }
        XCTAssertTrue(studio.sideRuns[run]?.lanes.first?.steps.contains { $0.kind == "tool" } ?? false)
        XCTAssertTrue(studio.runs.isEmpty)
    }

    func testMemorySkillsAndDocumentsAreKept() async throws {
        let studio = try await ready()
        XCTAssertFalse(studio.skills.isEmpty)
        studio.remember("My boat leaves at nine")
        await eventually(5, "memory") { studio.memories.first?.text == "My boat leaves at nine" }
        let composed = try await studio.composed("When does my boat leave?")
        XCTAssertTrue(composed.text.hasPrefix("When does my boat leave?"))
        XCTAssertTrue(composed.text.contains("My boat leaves at nine"))
        XCTAssertTrue(composed.used.contains { $0.kind == "memory" })
        studio.forget(try XCTUnwrap(studio.memories.first))
        await eventually(5, "forgotten") { studio.memories.isEmpty }
    }

    func testTheDoorForOtherProgramsOpensAndCloses() async throws {
        let studio = try await ready()
        XCTAssertFalse(studio.gateway.on)
        studio.openGateway(true)
        await eventually(5, "it opens") { studio.gateway.on }
        XCTAssertTrue(studio.gateway.openaiUrl?.hasPrefix("http://127.0.0.1:") ?? false)
        XCTAssertGreaterThan(studio.gateway.token?.count ?? 0, 30)
        studio.openGateway(false)
        await eventually(5, "it closes") { !studio.gateway.on }
    }

    /// Text that is meant to be read must stand out from what is behind it, in light and dark.
    func testTextColoursAreReadable() throws {
        func luminance(_ colour: NSColor, on back: NSColor) -> (Double, Double) {
            let c = colour.usingColorSpace(.sRGB)!, b = back.usingColorSpace(.sRGB)!
            func linear(_ v: Double) -> Double { v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4) }
            func mix(_ f: CGFloat, _ g: CGFloat) -> Double { Double(f * c.alphaComponent + g * (1 - c.alphaComponent)) }
            let front = 0.2126 * linear(mix(c.redComponent, b.redComponent)) + 0.7152 * linear(mix(c.greenComponent, b.greenComponent)) + 0.0722 * linear(mix(c.blueComponent, b.blueComponent))
            let behind = 0.2126 * linear(Double(b.redComponent)) + 0.7152 * linear(Double(b.greenComponent)) + 0.0722 * linear(Double(b.blueComponent))
            return (front, behind)
        }
        for name in [NSAppearance.Name.aqua, .darkAqua] {
            try XCTUnwrap(NSAppearance(named: name)).performAsCurrentDrawingAppearance {
                for (what, colour) in [("quiet", Theme.quiet), ("accent", Theme.accent), ("bad", Theme.badText)] {
                    for back in [NSColor.windowBackgroundColor, .controlBackgroundColor, .textBackgroundColor] {
                        let (a, b) = luminance(NSColor(colour), on: back)
                        let ratio = (max(a, b) + 0.05) / (min(a, b) + 0.05)
                        XCTAssertGreaterThanOrEqual(ratio, 4.5, "\(what) in \(name.rawValue)")
                    }
                }
                let (a, b) = luminance(.white, on: NSColor(Theme.prominent))
                XCTAssertGreaterThanOrEqual((max(a, b) + 0.05) / (min(a, b) + 0.05), 4.5, "white on the main button")
            }
        }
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
