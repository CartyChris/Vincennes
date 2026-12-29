import WebKit
import XCTest
@testable import VincennesKit

@MainActor
final class SiteTests: XCTestCase {
    private func controller() -> SiteController {
        let site = SiteController(store: .temporary, decide: SitePolicy(bridge: nil).decide)
        site.practicePage = PracticeSite.html
        return site
    }

    private func value(_ script: String, _ view: WKWebView) async -> String? {
        try? await view.callAsyncJavaScript("return String(\(script))", arguments: [:], in: nil, contentWorld: .page) as? String
    }

    /// S1. Nothing of ours is in the page, and the page has no way to call us.
    func testSiteViewHasNoScriptsOrHandlers() async {
        let site = controller()
        let tab = site.open()
        let window = hostInWindow(tab.webView)
        defer { window.close() }
        await eventually(10, "page loads") { await self.value("document.title", tab.webView) == "Practice page" }
        XCTAssertTrue(tab.webView.configuration.userContentController.userScripts.isEmpty)
        let handlers = await value("Object.keys((window.webkit && window.webkit.messageHandlers) || {}).length", tab.webView)
        XCTAssertEqual(handlers, "0")
        XCTAssertFalse(tab.webView.isInspectable)
    }

    func testUserAgentSaysWhatThisIs() async {
        let site = controller()
        let tab = site.open()
        await eventually(10, "page loads") { await self.value("document.title", tab.webView) == "Practice page" }
        let agent = await value("navigator.userAgent", tab.webView) ?? ""
        XCTAssertTrue(agent.contains("Vincennes/"), agent)
        XCTAssertFalse(agent.contains("Safari/"), "Never pose as Safari")
    }

    /// Paste lands in the box the person clicked, and nothing is sent.
    func testPasteFillsTheBoxAndDoesNotSend() async throws {
        let site = controller()
        let tab = site.open()
        let window = hostInWindow(tab.webView)
        defer { window.close() }
        await eventually(10, "page loads") { await self.value("document.title", tab.webView) == "Practice page" }
        NSApp.activate(ignoringOtherApps: true)
        window.makeFirstResponder(tab.webView)
        _ = await value("document.getElementById('box').focus()", tab.webView)
        let text = "Line one\nLine two <b>not bold</b>"
        XCTAssertTrue(site.paste(text))
        await eventually(10, "text arrives") { await self.value("document.getElementById('box').value", tab.webView) == text }
        let sent = await value("document.querySelectorAll('.me').length", tab.webView)
        XCTAssertEqual(sent, "0")
    }

    /// S7. Without the core the site still opens, with the smaller address rule.
    func testSiteWorksWithoutTheCore() async {
        let studio = Studio(bridge: nil, practice: true)
        await studio.start()
        XCTAssertNotNil(studio.notice)
        let tab = studio.site.open()
        await eventually(10, "page loads") { await self.value("document.title", tab.webView) == "Practice page" }
    }

    func testFallbackAgreesWithTheCore() throws {
        let policy = SitePolicy(bridge: try practiceBridge())
        for address in ["https://venice.ai/chat", "https://auth.venice.ai/", "https://venice.ai.evil.example/", "https://user@venice.ai/", "file:///etc/passwd", "javascript:alert(1)", "about:blank", "vincennes-lab://x/"] {
            for kind in ["main", "popup", "frame"] {
                let url = URL(string: address)!
                let core = policy.decide(url, kind), fallback = SitePolicy.fallback(url, kind)
                XCTAssertEqual(core.action, fallback.action, "\(address) \(kind)")
                XCTAssertEqual(core.trust == "venice", fallback.trust == "venice", address)
            }
        }
    }

    func testDownloadNamesStayInTheFolder() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        for name in ["../../evil.html", "/etc/passwd", "...", "", "a/b.png", ".hidden"] {
            let url = SiteTab.freeName(for: name, in: folder)
            XCTAssertEqual(url.deletingLastPathComponent().standardizedFileURL.path, folder.standardizedFileURL.path, name)
            XCTAssertFalse(url.lastPathComponent.hasPrefix("."), name)
        }
        try Data().write(to: folder.appendingPathComponent("page.html"))
        XCTAssertEqual(SiteTab.freeName(for: "page.html", in: folder).lastPathComponent, "page 2.html")
    }
}
