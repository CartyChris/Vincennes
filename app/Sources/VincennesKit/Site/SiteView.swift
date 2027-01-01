import AppKit
import SwiftUI
import WebKit

struct WebContainer: NSViewRepresentable {
    let webView: WKWebView
    /// Below 1 the page is laid out wider than its view. Nil leaves the person's own zoom alone.
    var zoom: CGFloat?
    func makeNSView(context: Context) -> NSView { NSView() }
    func updateNSView(_ host: NSView, context: Context) {
        if let zoom, webView.pageZoom != zoom { webView.pageZoom = zoom }
        guard webView.superview !== host else { return }
        host.subviews.forEach { $0.removeFromSuperview() }
        webView.frame = host.bounds
        webView.autoresizingMask = [.width, .height]
        host.addSubview(webView)
    }
}

/// Carries the page's own background on behind the panel, so the panel lies on the site.
private struct PageBackdrop: NSViewRepresentable {
    let webView: WKWebView
    func makeNSView(context: Context) -> Backdrop { Backdrop() }
    func updateNSView(_ view: Backdrop, context: Context) { view.follow(webView) }

    final class Backdrop: NSView {
        private weak var followed: WKWebView?
        private var watcher: NSKeyValueObservation?
        func follow(_ webView: WKWebView) {
            guard followed !== webView else { return }
            followed = webView
            watcher = webView.observe(\.underPageBackgroundColor) { [weak self] _, _ in MainActor.assumeIsolated { self?.needsDisplay = true } }
            needsDisplay = true
        }
        override func draw(_ dirtyRect: NSRect) {
            let color: NSColor = followed?.underPageBackgroundColor ?? NSColor.windowBackgroundColor
            color.setFill()
            bounds.fill()
        }
    }
}

/// The live Venice site with the studio laid over it. The page makes room for the panel, or the
/// panel floats over the page and leaves the foot of it free, where Venice's message box is.
struct SiteView: View {
    @Environment(Studio.self) private var studio
    private static let panelWidth: CGFloat = 360

    var body: some View {
        let beside = studio.panelOpen && studio.panelDocked
        VStack(spacing: 0) {
            if studio.site.tabs.count > 1 {
                TabStrip()
                Divider()
            }
            if studio.site.findOpen {
                FindBar()
                Divider()
            }
            ZStack(alignment: .topTrailing) {
                if beside, let tab = studio.site.current { PageBackdrop(webView: tab.webView) }
                page
                    .overlay(alignment: .top) {
                        // At the top, because Venice's message box is at the foot of the page.
                        VStack(spacing: 10) {
                            ClipboardOffer()
                            DownloadTray()
                        }.padding(.top, studio.notice == nil ? 14 : 96)
                    }
                    .padding(.trailing, beside ? Self.panelWidth + 24 : 0)
                if studio.panelOpen {
                    StudioPanel()
                        .frame(width: Self.panelWidth)
                        .frame(maxHeight: beside ? CGFloat.infinity : 620)
                        .floatingSurface()
                        .padding(.top, 12).padding(.trailing, 12)
                        .padding(.bottom, beside ? 12 : 140)
                        .transition(.move(edge: .trailing).combined(with: .opacity))
                }
            }
        }
        .toolbar { controls }
        .onAppear { if studio.site.tabs.isEmpty { studio.site.open() } }
    }

    @ToolbarContentBuilder private var controls: some ToolbarContent {
        ToolbarItemGroup(placement: .navigation) {
            Button("Back", systemImage: "chevron.left") { studio.site.current?.webView.goBack() }
                .disabled(studio.site.current?.canGoBack != true).help("Back (⌘[)")
            Button("Forward", systemImage: "chevron.right") { studio.site.current?.webView.goForward() }
                .disabled(studio.site.current?.canGoForward != true).help("Forward (⌘])")
            if studio.site.current?.isLoading == true {
                Button("Stop", systemImage: "xmark") { studio.site.current?.webView.stopLoading() }.help("Stop loading")
            } else {
                Button("Reload", systemImage: "arrow.clockwise") { studio.site.current?.reload() }
                    .disabled(studio.site.current == nil).help("Reload (⌘R)")
            }
            Button("Venice home", systemImage: "house") { studio.site.current?.go(to: studio.site.home) }
                .disabled(studio.site.current == nil).help("Go to Venice's home page")
        }
        ToolbarItem(placement: .principal) {
            if let tab = studio.site.current { AddressPill(tab: tab, isPractice: studio.isPractice) }
        }
        ToolbarItemGroup(placement: .primaryAction) {
            Button("New tab", systemImage: "plus") { studio.site.open() }.help("New Venice tab (⌘T)")
            Toggle(isOn: Binding(get: { studio.panelOpen }, set: { open in withAnimation(.snappy) { studio.panelOpen = open } })) {
                Label("Studio", systemImage: "wand.and.rays").labelStyle(.titleAndIcon)
            }.toggleStyle(.button).tint(Theme.prominent).help(studio.panelOpen ? "Hide the studio panel (⌘J)" : "Show the studio panel (⌘J)")
        }
    }

    @ViewBuilder private var page: some View {
        if let tab = studio.site.current {
            ZStack(alignment: .top) {
                WebContainer(webView: tab.webView).id(tab.id)
                LoadingLine(tab: tab)
                if let problem = tab.problem {
                    EmptyState(symbol: "wifi.exclamationmark", title: "This page didn't load", text: problem) {
                        Button("Reload") { tab.reload() }.keyboardShortcut(.defaultAction).primaryAction()
                    }.background(.background)
                }
            }
        } else {
            EmptyState(symbol: "globe", title: "No Venice tab is open", text: "Open Venice to sign in and use every part of the site.") {
                Button("Open Venice") { studio.site.open() }.keyboardShortcut(.defaultAction).primaryAction()
            }
        }
    }
}

private struct LoadingLine: View {
    var tab: SiteTab
    var body: some View {
        if tab.isLoading {
            GeometryReader { box in
                Theme.accent.frame(width: box.size.width * tab.progress, height: 2)
            }.frame(height: 2).accessibilityHidden(true).allowsHitTesting(false)
        }
    }
}

private struct TabStrip: View {
    @Environment(Studio.self) private var studio
    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 4) {
                ForEach(studio.site.tabs) { tab in
                    let selected = tab.id == studio.site.selected
                    HStack(spacing: 2) {
                        Button { studio.site.selected = tab.id } label: {
                            Text(tab.title.count > 26 ? "\(tab.title.prefix(25))…" : tab.title).lineLimit(1).contentShape(Rectangle())
                        }.buttonStyle(.plain).help(tab.title).accessibilityAddTraits(selected ? .isSelected : [])
                        Button("Close \(tab.title)", systemImage: "xmark") { studio.site.close(tab.id) }.imageScale(.small).quietIcon("Close tab")
                    }
                    .font(.callout)
                    .padding(.leading, 12).padding(.trailing, 4)
                    .background(selected ? Theme.accent.opacity(0.16) : .clear, in: Capsule())
                }
            }.padding(.horizontal, 10).padding(.vertical, 5)
        }
    }
}

private struct FindBar: View {
    @Environment(Studio.self) private var studio
    @State private var query = ""
    @FocusState private var focused: Bool

    var body: some View {
        HStack(spacing: 6) {
            TextField("Find on this page", text: $query).textFieldStyle(.roundedBorder).frame(width: 260).focused($focused).onSubmit { find() }
            Button("Previous", systemImage: "chevron.up") { find(backwards: true) }.quietIcon("Previous match").disabled(query.isEmpty)
            Button("Next", systemImage: "chevron.down") { find() }.quietIcon("Next match").disabled(query.isEmpty)
            Spacer()
            Button("Done") { studio.site.findOpen = false }
        }
        .padding(.horizontal, 12).padding(.vertical, 7)
        .onAppear { focused = true }
        .onExitCommand { studio.site.findOpen = false }
    }

    private func find(backwards: Bool = false) {
        let configuration = WKFindConfiguration()
        configuration.backwards = backwards
        configuration.wraps = true
        Task {
            let found = try? await studio.site.current?.webView.find(query, configuration: configuration)
            if found?.matchFound == false { studio.say("“\(query)” isn't on this page.") }
        }
    }
}

/// Always shows whose page this is.
struct AddressPill: View {
    var tab: SiteTab
    var isPractice: Bool
    var body: some View {
        let named = tab.url?.host().flatMap { $0.isEmpty ? nil : $0 }
        // A page without an address could be written by anyone, so it never gets Venice's name or a lock.
        let host = named ?? (isPractice ? "Practice page" : tab.url == nil ? "Opening" : "No web address")
        let known = tab.trust == "venice" || tab.trust == "signin" || isPractice
        HStack(spacing: 7) {
            Image(systemName: known ? "lock.fill" : "exclamationmark.triangle.fill").imageScale(.small)
                .foregroundStyle(known ? Theme.quiet : Theme.warn)
            Text(known || tab.url == nil ? host : "\(host) (not Venice)").lineLimit(1).font(.callout)
        }
        .padding(.horizontal, 12).frame(minWidth: 180, maxWidth: 340).frame(height: 26)
        .modifier(PillFill())
        .contextMenu { Button("Copy address") { NSPasteboard.general.clearContents(); NSPasteboard.general.setString(tab.url?.absoluteString ?? "", forType: .string) }
            Button("Open in your browser") { if let url = tab.url { NSWorkspace.shared.open(url) } } }
        .help(tab.url?.absoluteString ?? "")
        .accessibilityLabel("Address: \(host)")
    }
}

/// macOS 26 puts toolbar items on glass of its own. Older versions need the capsule drawn.
private struct PillFill: ViewModifier {
    @ViewBuilder func body(content: Content) -> some View {
        if #available(macOS 26.0, *) { content } else { content.background(.quaternary.opacity(0.6), in: Capsule()) }
    }
}

/// Appears when code is copied from Venice's page.
struct ClipboardOffer: View {
    @Environment(Studio.self) private var studio
    @Environment(Drafts.self) private var drafts
    var body: some View {
        if let offer = studio.clipboard.offer {
            let relay = studio.relay?.state == "waiting_copy"
            HStack(spacing: 12) {
                Image(systemName: relay ? "arrow.triangle.2.circlepath" : offer.finding == nil ? "testtube.2" : "checkmark.shield").foregroundStyle(Theme.accent)
                VStack(alignment: .leading, spacing: 1) {
                    Text(relay ? "Use this as Venice's answer?" : offer.finding != nil ? "This answer has a fault" : "You copied \(offer.kind.map(Self.name) ?? "code")").fontWeight(.medium)
                    Text((relay ? nil : offer.finding) ?? "\(offer.title.map { "\($0), " } ?? "")\(offer.lines) lines").font(.caption).foregroundStyle(Theme.quiet).lineLimit(1)
                }
                Button(relay ? "Use it" : offer.finding != nil ? "See the fix" : "Test in Lab") {
                    studio.clipboard.offer = nil
                    if relay { studio.captureForRelay(offer.text) }
                    else if offer.finding != nil { drafts.answer = offer.text; studio.panelTab = .check; studio.panelOpen = true }
                    else { studio.labFromText(offer.text, source: ["type": "site"], inPanel: true) }
                }.primaryAction()
                Button("Dismiss", systemImage: "xmark") { studio.clipboard.offer = nil }.quietIcon("Dismiss")
            }
            .padding(.horizontal, 16).padding(.vertical, 10).floatingSurface(radius: 24)
            .transition(.move(edge: .top).combined(with: .opacity))
        }
    }
    static func name(_ kind: String) -> String {
        ["html": "a web page", "react": "a React component", "svg": "an SVG image", "markdown": "a document", "js": "JavaScript", "css": "a stylesheet", "json": "JSON"][kind] ?? "code"
    }
}

private struct DownloadTray: View {
    @Environment(Studio.self) private var studio
    var body: some View {
        if let file = studio.site.downloads.first {
            HStack(spacing: 10) {
                switch file.state {
                case .loading: ProgressView().controlSize(.small)
                case .done: Image(systemName: "arrow.down.circle.fill").foregroundStyle(Theme.good)
                case .failed: Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.warn)
                }
                VStack(alignment: .leading) {
                    Text(file.name).lineLimit(1).frame(maxWidth: 200, alignment: .leading)
                    if case .failed(let why) = file.state { Text(why).font(.caption).foregroundStyle(Theme.quiet).lineLimit(2).frame(maxWidth: 220, alignment: .leading) }
                }
                if file.opensInLab, let url = file.url { Button("Open in Lab") { studio.site.onOpenInLab(url); dismiss() } }
                if file.state == .done, let url = file.url { Button("Show", systemImage: "folder") { NSWorkspace.shared.activateFileViewerSelecting([url]) }.quietIcon("Show in Finder") }
                Button("Dismiss", systemImage: "xmark") { dismiss() }.quietIcon("Dismiss")
            }
            .padding(.horizontal, 14).padding(.vertical, 9).floatingSurface(radius: 16)
        }
    }
    private func dismiss() { studio.site.downloads.removeAll { $0.state != .loading } }
}
