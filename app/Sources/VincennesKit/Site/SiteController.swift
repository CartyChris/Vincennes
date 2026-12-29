import AppKit
import Observation
import UniformTypeIdentifiers
import WebKit

public enum Site {
    public enum Store: Sendable {
        /// Cookies and storage stay in this app's own container, like a browser profile.
        case persistent
        case temporary
        @MainActor var dataStore: WKWebsiteDataStore { self == .persistent ? .default() : .nonPersistent() }
    }

    /// The live site gets an ordinary browser: no scripts of ours, no message handlers, and a
    /// user agent that says what this is.
    @MainActor static func configuration(_ store: WKWebsiteDataStore) -> WKWebViewConfiguration {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = store
        configuration.applicationNameForUserAgent = "Vincennes/\(version)"
        configuration.preferences.isElementFullscreenEnabled = true
        configuration.allowsAirPlayForMediaPlayback = true
        // Windows only from a click, so a page can't flood the screen or the default browser.
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        return configuration
    }

    static let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.1"
}

struct SavedFile: Identifiable, Equatable {
    let id = UUID()
    var name: String
    var url: URL?
    var state: State
    enum State: Equatable { case loading, done, failed(String) }
    var opensInLab: Bool {
        guard state == .done, let url else { return false }
        return ["html", "htm", "svg", "jsx", "tsx", "js", "ts", "css", "json", "md"].contains(url.pathExtension.lowercased())
    }
}

/// Tabs, windows and downloads for the live Venice site.
@MainActor @Observable
final class SiteController {
    private(set) var tabs: [SiteTab] = []
    var selected: UUID?
    var home = URL(string: "https://venice.ai/")!
    var downloads: [SavedFile] = []
    var findOpen = false
    /// In Practice mode a local page stands in for the site, and nothing goes online.
    @ObservationIgnored var practicePage: String?

    @ObservationIgnored let decide: (URL, String) -> NavDecision
    @ObservationIgnored let store: WKWebsiteDataStore
    @ObservationIgnored var onNotice: (String, String?) -> Void = { _, _ in }
    @ObservationIgnored var onOpenInLab: (URL) -> Void = { _ in }

    init(store: Site.Store, decide: @escaping (URL, String) -> NavDecision) {
        self.store = store.dataStore
        self.decide = decide
    }

    var current: SiteTab? { tabs.first { $0.id == selected } }

    @discardableResult
    func open(_ url: URL? = nil) -> SiteTab {
        let tab = SiteTab(controller: self, configuration: Site.configuration(store))
        tabs.append(tab)
        selected = tab.id
        tab.go(to: url ?? home)
        return tab
    }

    /// For a window Venice opens on its own site. WebKit requires the configuration it hands over.
    func adopt(_ configuration: WKWebViewConfiguration) -> SiteTab {
        let tab = SiteTab(controller: self, configuration: configuration)
        tabs.append(tab)
        selected = tab.id
        return tab
    }

    func close(_ id: UUID) {
        guard let index = tabs.firstIndex(where: { $0.id == id }) else { return }
        tabs[index].webView.stopLoading()
        tabs.remove(at: index)
        if selected == id { selected = tabs.indices.contains(index) ? tabs[index].id : tabs.last?.id }
    }

    /// Edit > Paste, aimed at Venice's page. The text stays on the clipboard as a fallback.
    /// False when the tab isn't on Venice, so a draft never lands on another site by mistake.
    func paste(_ text: String) -> Bool {
        guard let tab = current, tab.trust == "venice" || practicePage != nil, let window = tab.webView.window else { return false }
        let board = NSPasteboard.general
        board.clearContents()
        board.setString(text, forType: .string)
        window.makeFirstResponder(tab.webView)
        NSApp.sendAction(#selector(NSTextView.pasteAsPlainText(_:)), to: tab.webView, from: nil)
        return true
    }

    /// Signs out of Venice in this app by removing everything the site stored here.
    func forgetEverything() async {
        await store.removeData(ofTypes: WKWebsiteDataStore.allWebsiteDataTypes(), modifiedSince: .distantPast)
        tabs.forEach { $0.go(to: home) }
    }
}

@MainActor @Observable
final class SiteTab: NSObject, Identifiable {
    let id = UUID()
    @ObservationIgnored let webView: WKWebView
    @ObservationIgnored private weak var controller: SiteController?
    @ObservationIgnored private var watchers: [NSKeyValueObservation] = []
    @ObservationIgnored private var popups: [SitePopup] = []
    @ObservationIgnored private var files: [ObjectIdentifier: UUID] = [:]

    var title = "Venice"
    var url: URL?
    var progress = 0.0
    var isLoading = false
    var canGoBack = false
    var canGoForward = false
    var trust = "none"
    var problem: String?

    init(controller: SiteController, configuration: WKWebViewConfiguration) {
        self.controller = controller
        webView = WKWebView(frame: NSRect(x: 0, y: 0, width: 1100, height: 760), configuration: configuration)
        super.init()
        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.allowsBackForwardNavigationGestures = true
        webView.allowsMagnification = true
        watchers = [
            webView.observe(\.title) { [weak self] view, _ in MainActor.assumeIsolated { self?.title = view.title.flatMap { $0.isEmpty ? nil : $0 } ?? "Venice" } },
            webView.observe(\.url) { [weak self] view, _ in MainActor.assumeIsolated { self?.moved(to: view.url) } },
            webView.observe(\.estimatedProgress) { [weak self] view, _ in MainActor.assumeIsolated { self?.progress = view.estimatedProgress } },
            webView.observe(\.isLoading) { [weak self] view, _ in MainActor.assumeIsolated { self?.isLoading = view.isLoading } },
            webView.observe(\.canGoBack) { [weak self] view, _ in MainActor.assumeIsolated { self?.canGoBack = view.canGoBack } },
            webView.observe(\.canGoForward) { [weak self] view, _ in MainActor.assumeIsolated { self?.canGoForward = view.canGoForward } },
        ]
    }

    private func moved(to url: URL?) {
        self.url = url
        trust = url.flatMap { controller?.decide($0, "main").trust } ?? "none"
    }

    func go(to url: URL) {
        problem = nil
        if let page = controller?.practicePage { webView.loadHTMLString(page, baseURL: nil) } else { webView.load(URLRequest(url: url)) }
    }

    func reload() {
        guard let controller else { return }
        problem = nil
        if webView.url == nil || controller.practicePage != nil { go(to: url ?? controller.home) } else { webView.reload() }
    }

    fileprivate func openOutside(_ url: URL) {
        let web = ["https", "http"].contains(url.scheme?.lowercased() ?? "")
        if !web {
            let alert = NSAlert()
            alert.messageText = "Open another app?"
            alert.informativeText = "This page wants to open a \(url.scheme ?? "") link in another app on your Mac."
            alert.addButton(withTitle: "Open")
            alert.addButton(withTitle: "Cancel")
            guard alert.runModal() == .alertFirstButtonReturn else { return }
        }
        NSWorkspace.shared.open(url)
    }

    fileprivate func track(_ download: WKDownload) {
        download.delegate = self
        let file = SavedFile(name: "Download", url: nil, state: .loading)
        files[ObjectIdentifier(download)] = file.id
        controller?.downloads.insert(file, at: 0)
    }

    private func update(_ download: WKDownload, _ change: (inout SavedFile) -> Void) {
        guard let id = files[ObjectIdentifier(download)], let index = controller?.downloads.firstIndex(where: { $0.id == id }) else { return }
        change(&controller!.downloads[index])
    }
}

extension SiteTab: WKNavigationDelegate {
    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void) {
        guard let url = action.request.url, let controller else { return decisionHandler(.cancel) }
        if action.shouldPerformDownload {
            return decisionHandler(controller.decide(url, "download").action == "block" ? .cancel : .download)
        }
        // A nil target frame becomes a new window, which createWebViewWith decides.
        guard let frame = action.targetFrame else { return decisionHandler(.allow) }
        let decision = controller.decide(url, frame.isMainFrame ? "main" : "frame")
        switch decision.action {
        case "allow": decisionHandler(.allow)
        case "external":
            decisionHandler(.cancel)
            if frame.isMainFrame { openOutside(url) }
        default:
            decisionHandler(.cancel)
            if frame.isMainFrame { controller.onNotice("Vincennes didn't open that link.", "It uses an address type that web pages shouldn't open.") }
        }
    }

    func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse, decisionHandler: @escaping @MainActor (WKNavigationResponsePolicy) -> Void) {
        let attachment = (response.response as? HTTPURLResponse)?
            .value(forHTTPHeaderField: "Content-Disposition")?.lowercased().hasPrefix("attachment") ?? false
        decisionHandler(response.canShowMIMEType && !attachment ? .allow : .download)
    }

    func webView(_ webView: WKWebView, navigationAction: WKNavigationAction, didBecome download: WKDownload) { track(download) }
    func webView(_ webView: WKWebView, navigationResponse: WKNavigationResponse, didBecome download: WKDownload) { track(download) }
    func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) { problem = nil }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        let error = error as NSError
        // Cancelled, or turned into a download.
        if error.code == NSURLErrorCancelled || (error.domain == "WebKitErrorDomain" && error.code == 102) { return }
        problem = error.localizedDescription
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        problem = "This page stopped working. Reload it to go on. You're still signed in."
    }
}

extension SiteTab: WKUIDelegate {
    func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration, for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        guard let controller else { return nil }
        let url = action.request.url
        let address = url?.absoluteString ?? ""
        // Sign-in windows often open empty and move on at once.
        let decision = address.isEmpty ? NavDecision(action: "allow", trust: "none", host: "") : controller.decide(url!, "popup")
        switch (decision.action, decision.trust) {
        case ("allow", "venice") where windowFeatures.width == nil:
            return controller.adopt(configuration).webView
        case ("allow", _):
            let popup = SitePopup(configuration: configuration, decide: controller.decide, parent: webView.window) { [weak self] closed in
                self?.popups.removeAll { $0 === closed }
            }
            popups.append(popup)
            return popup.webView
        case ("external", _):
            if let url { openOutside(url) }
            return nil
        default:
            return nil
        }
    }

    func webViewDidClose(_ webView: WKWebView) { controller?.close(id) }

    func webView(_ webView: WKWebView, runJavaScriptAlertPanelWithMessage message: String, initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping @MainActor () -> Void) {
        PageDialog.alert(message, from: frame, over: webView.window) { completionHandler() }
    }
    func webView(_ webView: WKWebView, runJavaScriptConfirmPanelWithMessage message: String, initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping @MainActor (Bool) -> Void) {
        PageDialog.confirm(message, from: frame, over: webView.window, completionHandler)
    }
    func webView(_ webView: WKWebView, runJavaScriptTextInputPanelWithPrompt prompt: String, defaultText: String?, initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping @MainActor (String?) -> Void) {
        PageDialog.prompt(prompt, value: defaultText ?? "", from: frame, over: webView.window, completionHandler)
    }

    func webView(_ webView: WKWebView, runOpenPanelWith parameters: WKOpenPanelParameters, initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping @MainActor ([URL]?) -> Void) {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = parameters.allowsMultipleSelection
        panel.canChooseDirectories = parameters.allowsDirectories
        panel.message = "Choose files to send to \(frame.securityOrigin.host)"
        let done: (NSApplication.ModalResponse) -> Void = { completionHandler($0 == .OK ? panel.urls : nil) }
        if let window = webView.window { panel.beginSheetModal(for: window, completionHandler: done) } else { done(panel.runModal()) }
    }

    func webView(_ webView: WKWebView, requestMediaCapturePermissionFor origin: WKSecurityOrigin, initiatedByFrame frame: WKFrameInfo, type: WKMediaCaptureType, decisionHandler: @escaping @MainActor (WKPermissionDecision) -> Void) {
        let venice = origin.host == "venice.ai" || origin.host.hasSuffix(".venice.ai")
        decisionHandler(venice && origin.protocol == "https" ? .prompt : .deny)
    }
}

extension SiteTab: WKDownloadDelegate {
    func download(_ download: WKDownload, decideDestinationUsing response: URLResponse, suggestedFilename: String, completionHandler: @escaping @MainActor (URL?) -> Void) {
        guard let folder = FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first else { return completionHandler(nil) }
        let url = Self.freeName(for: suggestedFilename, in: folder)
        update(download) { $0.name = url.lastPathComponent; $0.url = url }
        completionHandler(url)
    }

    func downloadDidFinish(_ download: WKDownload) {
        update(download) { $0.state = .done }
        files[ObjectIdentifier(download)] = nil
    }

    func download(_ download: WKDownload, didFailWithError error: Error, resumeData: Data?) {
        update(download) { $0.state = .failed(error.localizedDescription) }
        files[ObjectIdentifier(download)] = nil
    }

    /// Keeps the suggested name inside the folder and never replaces a file.
    nonisolated static func freeName(for suggestion: String, in folder: URL) -> URL {
        var name = suggestion.replacingOccurrences(of: "/", with: "-").replacingOccurrences(of: ":", with: "-")
        name = String(name.drop { $0 == "." }.prefix(180))
        if name.isEmpty { name = "Venice download" }
        let base = (name as NSString).deletingPathExtension, ext = (name as NSString).pathExtension
        var url = folder.appendingPathComponent(name)
        var number = 2
        while FileManager.default.fileExists(atPath: url.path) {
            url = folder.appendingPathComponent(ext.isEmpty ? "\(base) \(number)" : "\(base) \(number).\(ext)")
            number += 1
        }
        return url
    }
}

/// A sign-in or payment window. Its bar always shows whose page it is.
@MainActor
final class SitePopup: NSObject, WKNavigationDelegate, WKUIDelegate, NSWindowDelegate {
    let webView: WKWebView
    private let panel: NSPanel
    private let label = NSTextField(labelWithString: "Opening…")
    private let decide: (URL, String) -> NavDecision
    private let closed: (SitePopup) -> Void
    private var watcher: NSKeyValueObservation?

    init(configuration: WKWebViewConfiguration, decide: @escaping (URL, String) -> NavDecision, parent: NSWindow?, closed: @escaping (SitePopup) -> Void) {
        self.decide = decide
        self.closed = closed
        webView = WKWebView(frame: NSRect(x: 0, y: 0, width: 520, height: 680), configuration: configuration)
        panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 520, height: 716), styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        super.init()
        panel.isReleasedWhenClosed = false
        panel.title = "Pop-up window"
        panel.delegate = self
        label.font = .systemFont(ofSize: 12, weight: .medium)
        label.lineBreakMode = .byTruncatingMiddle
        let bar = NSStackView(views: [label])
        bar.edgeInsets = NSEdgeInsets(top: 8, left: 14, bottom: 8, right: 14)
        let stack = NSStackView(views: [bar, webView])
        stack.orientation = .vertical
        stack.spacing = 0
        stack.setHuggingPriority(.defaultLow, for: .horizontal)
        webView.setContentHuggingPriority(.defaultLow, for: .vertical)
        panel.contentView = stack
        webView.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
        webView.navigationDelegate = self
        webView.uiDelegate = self
        watcher = webView.observe(\.url) { [weak self] view, _ in MainActor.assumeIsolated { self?.show(view.url) } }
        if let parent {
            panel.setFrameOrigin(NSPoint(x: parent.frame.midX - 260, y: parent.frame.midY - 358))
        } else { panel.center() }
        panel.makeKeyAndOrderFront(nil)
        show(webView.url)
    }

    private func show(_ url: URL?) {
        guard let url, let host = url.host(), !host.isEmpty else {
            label.stringValue = "This window has no web address yet. Don't sign in until it shows one."
            label.textColor = .systemOrange
            return
        }
        let trust = decide(url, "popup").trust
        label.stringValue = trust == "other" ? "You're on \(host), which isn't Venice" : "You're on \(host)"
        label.textColor = trust == "other" ? .systemOrange : .labelColor
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void) {
        guard let url = action.request.url else { return decisionHandler(.cancel) }
        // Judged as a main page: inside this window a provider may pass through hosts of its own.
        let kind = action.targetFrame?.isMainFrame == false ? "frame" : "main"
        decisionHandler(decide(url, kind).action == "allow" ? .allow : .cancel)
    }
    func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration, for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
        if let url = action.request.url, url.scheme == "https" { NSWorkspace.shared.open(url) }
        return nil
    }
    func webViewDidClose(_ webView: WKWebView) { panel.close() }
    func windowWillClose(_ notification: Notification) {
        webView.stopLoading()
        closed(self)
    }
}

/// Dialogs a page asks for, labelled with whose page asked.
@MainActor
enum PageDialog {
    private static func make(_ message: String, from frame: WKFrameInfo) -> NSAlert {
        let alert = NSAlert()
        alert.messageText = "\(frame.securityOrigin.host.isEmpty ? "This page" : frame.securityOrigin.host) says"
        alert.informativeText = String(message.prefix(2000))
        return alert
    }
    private static func show(_ alert: NSAlert, _ window: NSWindow?, _ done: @escaping (Bool) -> Void) {
        if let window { alert.beginSheetModal(for: window) { done($0 == .alertFirstButtonReturn) } }
        else { done(alert.runModal() == .alertFirstButtonReturn) }
    }
    static func alert(_ message: String, from frame: WKFrameInfo, over window: NSWindow?, _ done: @escaping () -> Void) {
        show(make(message, from: frame), window) { _ in done() }
    }
    static func confirm(_ message: String, from frame: WKFrameInfo, over window: NSWindow?, _ done: @escaping (Bool) -> Void) {
        let alert = make(message, from: frame)
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")
        show(alert, window, done)
    }
    static func prompt(_ message: String, value: String, from frame: WKFrameInfo, over window: NSWindow?, _ done: @escaping (String?) -> Void) {
        let alert = make(message, from: frame)
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")
        let field = NSTextField(string: value)
        field.frame = NSRect(x: 0, y: 0, width: 280, height: 24)
        alert.accessoryView = field
        show(alert, window) { done($0 ? field.stringValue : nil) }
    }
}
