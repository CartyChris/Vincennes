import AppKit
import Network
import Observation
import WebKit

struct LabLog: Identifiable, Equatable, Sendable {
    let id: Int
    var level: String
    var text: String
    var source: String?
    var line: Int?
    var isProblem: Bool { ["error", "rejection", "resource", "console.error"].contains(level) }
}

/// One artifact in one closed-off web view.
///
/// What keeps it closed, from the inside out: the page policy sent by the core, a content rule
/// list, a proxy setting that leads nowhere, a store that is never saved, and refusal of every
/// later navigation, window, download and capture request.
@MainActor @Observable
final class LabStage: NSObject {
    static let world = WKContentWorld.world(name: "vincennes-lab")
    static let scheme = "vincennes-lab"
    private static let maxLogs = 1000

    @ObservationIgnored let webView: WKWebView
    @ObservationIgnored private let opening: LabOpening
    @ObservationIgnored private let tester: String
    @ObservationIgnored private var received = 0
    @ObservationIgnored private var firstLoad = true
    @ObservationIgnored private var loadWaiters: [CheckedContinuation<String?, Never>] = []
    @ObservationIgnored private var finished: String??
    private(set) var logs: [LabLog] = []
    private(set) var crashed = false
    /// Navigations the page tried and the stage refused.
    private(set) var refused: [String] = []

    static func make(opening: LabOpening, scripts: LabScripts, bridge: CoreBridge) async throws -> LabStage {
        let rules = try await rules(for: opening)
        return LabStage(opening: opening, scripts: scripts, bridge: bridge, rules: rules)
    }

    private init(opening: LabOpening, scripts: LabScripts, bridge: CoreBridge, rules: WKContentRuleList) {
        self.opening = opening
        let store = WKWebsiteDataStore.nonPersistent()
        // Port 9 answers nobody. This also stops what a page policy can't, such as preconnect.
        var dead = ProxyConfiguration(socksv5Proxy: .hostPort(host: "127.0.0.1", port: 9))
        dead.allowFailover = false
        dead.excludedDomains = opening.cdnHosts
        store.proxyConfigurations = [dead]

        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = store
        configuration.setURLSchemeHandler(LabSchemeHandler(bridge: bridge, session: opening.session), forURLScheme: Self.scheme)
        configuration.preferences.inactiveSchedulingPolicy = .none
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        configuration.allowsAirPlayForMediaPlayback = false
        // WebRTC can talk past a proxy. The collector removes it from pages; this turns it off underneath
        // where the system has the switch.
        if configuration.preferences.responds(to: NSSelectorFromString("_setPeerConnectionEnabled:")) {
            configuration.preferences.setValue(false, forKey: "peerConnectionEnabled")
        }
        let content = configuration.userContentController
        content.add(rules)
        content.addUserScript(WKUserScript(source: scripts.collector, injectionTime: .atDocumentStart, forMainFrameOnly: false, in: .page))
        tester = scripts.tester
        webView = WKWebView(frame: NSRect(x: 0, y: 0, width: 1280, height: 800), configuration: configuration)
        super.init()
        content.add(LabLogReceiver(stage: self), contentWorld: .page, name: "lab")
        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.isInspectable = true
        webView.underPageBackgroundColor = .white
    }

    /// Blocks every load that isn't this scheme or a listed CDN. No list, no Lab.
    private static func rules(for opening: LabOpening) async throws -> WKContentRuleList {
        var list: [[String: Any]] = [["trigger": ["url-filter": ".*"], "action": ["type": "block"]]]
        for prefix in ["^\(scheme):", "^data:", "^blob:", "^about:"] {
            list.append(["trigger": ["url-filter": prefix], "action": ["type": "ignore-previous-rules"]])
        }
        for host in opening.cdnHosts {
            let pattern = "^https://\(host.replacingOccurrences(of: ".", with: "\\."))/"
            list.append(["trigger": ["url-filter": pattern, "resource-type": ["script", "style-sheet", "font"]], "action": ["type": "ignore-previous-rules"]])
        }
        let json = String(decoding: try JSONSerialization.data(withJSONObject: list), as: UTF8.self)
        let name = opening.cdnHosts.isEmpty ? "lab-closed" : "lab-cdn"
        guard let compiled = try await WKContentRuleListStore.default().compileContentRuleList(forIdentifier: name, encodedContentRuleList: json) else {
            throw CoreFailure(code: "internal", message: "The Lab couldn't close the network, so it didn't open this artifact.", hint: nil)
        }
        return compiled
    }

    func load() {
        guard let url = URL(string: opening.url) else { return finish("The Lab address is wrong.") }
        webView.load(URLRequest(url: url))
    }

    /// `nil` once the page has loaded, otherwise what went wrong.
    func loaded(within seconds: Double) async -> String? {
        if let finished { return finished }
        Task { [weak self] in
            try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
            // A page still loading something is tested as it stands.
            self?.finish(nil)
        }
        return await withCheckedContinuation { loadWaiters.append($0) }
    }

    private func finish(_ problem: String?) {
        guard finished == nil else { return }
        finished = .some(problem)
        loadWaiters.forEach { $0.resume(returning: problem) }
        loadWaiters = []
    }

    /// Puts the tester in its own world, which the page can't see or change. Call once, after loading.
    func prepare() async throws {
        _ = try await webView.evaluateJavaScript(tester + "\n;0", in: nil, contentWorld: Self.world)
    }

    /// Keeps a tested Copy button from replacing what the person has on their clipboard.
    func muteClipboard() async throws {
        _ = try await webView.evaluateJavaScript("""
        try { document.execCommand = () => true } catch {}
        try { for (const name of ["write", "writeText"]) Clipboard.prototype[name] = async () => {} } catch {}
        0
        """, in: nil, contentWorld: .page)
    }

    /// Runs one phase in the tester's own world. The answer is untrusted text for the core to judge.
    func measure(_ options: [String: Any]) async throws -> String {
        let answer = try await webView.callAsyncJavaScript(
            "return JSON.stringify(await __vincennesTest(options))", arguments: ["options": options], in: nil, contentWorld: Self.world)
        return answer as? String ?? "{}"
    }

    func merge(_ parts: [String]) async throws -> String {
        let answer = try await webView.callAsyncJavaScript(
            "return JSON.stringify(__vincennesMerge(texts.map(t => JSON.parse(t))))", arguments: ["texts": parts], in: nil, contentWorld: Self.world)
        return answer as? String ?? "{}"
    }

    func close() {
        finish("Closed.")
        webView.stopLoading()
        webView.navigationDelegate = nil
        webView.uiDelegate = nil
        webView.configuration.userContentController.removeAllScriptMessageHandlers()
        webView.configuration.userContentController.removeAllUserScripts()
        webView.removeFromSuperview()
        // A page in an endless loop would otherwise keep its process busy until the app quits.
        let kill = NSSelectorFromString("_killWebContentProcessAndResetState")
        if webView.responds(to: kill) { webView.perform(kill) }
    }

    func clearLogs() { logs = [] }

    fileprivate func receive(_ body: Any) {
        // The page can post anything here. Take text, cap it, act on nothing, and hang up on a flood.
        received += 1
        if received > 5000 {
            webView.configuration.userContentController.removeScriptMessageHandler(forName: "lab", contentWorld: .page)
            return
        }
        guard logs.count < Self.maxLogs, let fields = body as? [String: Any], fields["t"] as? String == "log",
              let level = fields["level"] as? String, let text = fields["text"] as? String else { return }
        logs.append(LabLog(
            id: logs.count, level: String(level.prefix(24)), text: String(text.prefix(2000)),
            source: (fields["source"] as? String).map { String($0.prefix(300)) }, line: (fields["line"] as? NSNumber)?.intValue))
    }
}

/// Breaks the retain cycle between the web view's configuration and its stage.
private final class LabLogReceiver: NSObject, WKScriptMessageHandler {
    weak var stage: LabStage?
    init(stage: LabStage) { self.stage = stage }
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        stage?.receive(message.body)
    }
}

extension LabStage: WKNavigationDelegate, WKUIDelegate {
    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void) {
        let url = action.request.url
        let mine = url?.scheme == Self.scheme && url?.host() == opening.session
        if action.shouldPerformDownload { return decisionHandler(.cancel) }
        if action.targetFrame?.isMainFrame == true {
            if firstLoad, mine {
                firstLoad = false
                return decisionHandler(.allow)
            }
            // Jumping to #section inside the page is not leaving it.
            if mine, let url, url.fragment != nil, url.path == webView.url?.path { return decisionHandler(.allow) }
            if refused.count < 50 { refused.append(String((url?.absoluteString ?? "").prefix(300))) }
            return decisionHandler(.cancel)
        }
        let inside = mine || ["about", "data", "blob"].contains(url?.scheme ?? "")
        decisionHandler(action.targetFrame != nil && inside ? .allow : .cancel)
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse, decisionHandler: @escaping @MainActor (WKNavigationResponsePolicy) -> Void) {
        decisionHandler(response.canShowMIMEType ? .allow : .cancel)
    }
    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) { finish(nil) }
    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) { finish(error.localizedDescription) }
    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) { finish(error.localizedDescription) }
    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        crashed = true
        finish("The page used too much memory or crashed.")
    }

    func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration, for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        if refused.count < 50 { refused.append("window: " + String((action.request.url?.absoluteString ?? "").prefix(280))) }
        return nil
    }
    func webView(_ webView: WKWebView, requestMediaCapturePermissionFor origin: WKSecurityOrigin, initiatedByFrame frame: WKFrameInfo, type: WKMediaCaptureType, decisionHandler: @escaping @MainActor (WKPermissionDecision) -> Void) {
        decisionHandler(.deny)
    }
}

/// Serves files of one session. A request for any other host gets nothing.
@MainActor
final class LabSchemeHandler: NSObject, WKURLSchemeHandler {
    private let bridge: CoreBridge
    private let session: String
    /// Requests WebKit still waits for. Touching a stopped one throws.
    private var live: Set<ObjectIdentifier> = []

    init(bridge: CoreBridge, session: String) {
        self.bridge = bridge
        self.session = session
    }

    func webView(_ webView: WKWebView, start task: WKURLSchemeTask) {
        guard let url = task.request.url, url.host() == session else { return task.didFailWithError(URLError(.fileDoesNotExist)) }
        let id = ObjectIdentifier(task), bridge = bridge, session = session, path = url.path(percentEncoded: true)
        live.insert(id)
        Task { @MainActor in
            // Off the main thread: the core may have to compile a component first.
            let page = await Task.detached { bridge.labFetch(session: session, path: path) }.value
            guard self.live.remove(id) != nil else { return }
            guard let page, let response = HTTPURLResponse(url: url, statusCode: page.status, httpVersion: "HTTP/1.1", headerFields: [
                "Content-Type": page.mime.hasPrefix("text/") ? "\(page.mime); charset=utf-8" : page.mime,
                "Content-Length": String(page.body.count),
                "Content-Security-Policy": page.csp,
                "X-Content-Type-Options": "nosniff",
                "Referrer-Policy": "no-referrer",
                "Cache-Control": "no-store",
            ]) else { return task.didFailWithError(URLError(.fileDoesNotExist)) }
            task.didReceive(response)
            task.didReceive(page.body)
            task.didFinish()
        }
    }

    func webView(_ webView: WKWebView, stop task: WKURLSchemeTask) { live.remove(ObjectIdentifier(task)) }
}

/// Tests an artifact from a clean start, away from the preview the person is using.
@MainActor
enum LabTester {
    static let widths = [375, 768, 1280]
    static let timeLimit: Double = 20

    static func run(opening: LabOpening, scripts: LabScripts, bridge: CoreBridge) async -> JSONValue {
        let stage: LabStage
        do { stage = try await LabStage.make(opening: opening, scripts: scripts, bridge: bridge) }
        catch { return failure(error.localizedDescription) }

        // Off to the side and see-through, but in a real window so the page lays out and animates.
        let window = NSWindow(contentRect: NSRect(x: -4000, y: 0, width: 1280, height: 800), styleMask: .borderless, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.ignoresMouseEvents = true
        window.hidesOnDeactivate = false
        window.collectionBehavior = [.transient, .ignoresCycle]
        window.alphaValue = 0.01
        window.contentView = NSView(frame: NSRect(x: 0, y: 0, width: 1280, height: 800))
        window.contentView?.addSubview(stage.webView)
        window.orderBack(nil)
        defer {
            stage.close()
            window.close()
        }

        var parts: [String] = []
        let work = Task { @MainActor () -> String? in
            stage.load()
            if let problem = await stage.loaded(within: 5) { return problem }
            try await stage.prepare()
            try await stage.muteClipboard()
            for width in widths {
                stage.webView.setFrameSize(NSSize(width: width, height: 800))
                parts.append(try await stage.measure(["phase": "width"]))
            }
            parts.append(try await stage.measure(["phase": "static"]))
            parts.append(try await stage.measure(["phase": "interact", "maxControls": 40]))
            return nil
        }
        let outcome = await firstOf(work, seconds: timeLimit)
        if stage.crashed { return failure("The page used too much memory or crashed.") }
        // A stuck page can't merge its own parts either, so report what is known: it got stuck.
        if case .failure(let problem) = outcome { return failure(problem) }
        guard let merged = try? await stage.merge(parts),
              var report = try? JSONDecoder().decode(JSONValue.self, from: Data(merged.utf8)) else { return failure("The page stopped answering.") }
        if !stage.refused.isEmpty, case .object(var fields) = report {
            var blocked: [JSONValue] = []
            if case .array(let seen)? = fields["blocked"] { blocked = seen }
            fields["blocked"] = .array(blocked + stage.refused.map { .string("Left the page: \($0)") })
            report = .object(fields)
        }
        return report
    }

    private enum Outcome { case success, failure(String) }

    /// A page in an endless loop never answers, so the wait is raced against a clock.
    private static func firstOf(_ work: Task<String?, Error>, seconds: Double) async -> Outcome {
        await withCheckedContinuation { continuation in
            var open = true
            func settle(_ outcome: Outcome) {
                guard open else { return }
                open = false
                continuation.resume(returning: outcome)
            }
            Task { @MainActor in
                do {
                    if let problem = try await work.value { settle(.failure(problem)) } else { settle(.success) }
                } catch {
                    let reason = (error as NSError).userInfo["WKJavaScriptExceptionMessage"] as? String
                    settle(.failure("The page stopped answering while it was being tested." + (reason.map { " (\($0.prefix(200)))" } ?? "")))
                }
            }
            Task { @MainActor in
                try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
                settle(.failure("The page didn't answer within \(Int(seconds)) seconds. It may be stuck in a loop."))
            }
        }
    }

    private static func failure(_ problem: String) -> JSONValue {
        ["loaded": false, "load_error": .string(problem), "text_length": 0, "visible_elements": 0, "errors": [], "warnings": [],
         "blocked": [], "widths": [], "a11y": [], "interactions": ["found": 0, "pressed": 0, "errors": []],
         "timing": ["load_ms": 0], "custom": [], "truncated": true]
    }
}
