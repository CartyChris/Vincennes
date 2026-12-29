import AppKit
import SwiftUI
import WebKit

struct WebContainer: NSViewRepresentable {
    let webView: WKWebView
    func makeNSView(context: Context) -> NSView { NSView() }
    func updateNSView(_ host: NSView, context: Context) {
        guard webView.superview !== host else { return }
        host.subviews.forEach { $0.removeFromSuperview() }
        webView.frame = host.bounds
        webView.autoresizingMask = [.width, .height]
        host.addSubview(webView)
    }
}

/// The live Venice site with the studio floating over it, docked beside it, or out of the way.
struct SiteView: View {
    @Environment(Studio.self) private var studio

    var body: some View {
        @Bindable var studio = studio
        VStack(spacing: 0) {
            SiteBar()
            Divider()
            HStack(spacing: 0) {
                ZStack(alignment: .topTrailing) {
                    page
                    if studio.panelOpen, !studio.panelDocked {
                        StudioPanel().frame(width: 384).frame(maxHeight: 640).floatingSurface().padding(16)
                            .transition(.move(edge: .trailing).combined(with: .opacity))
                    }
                }
                .overlay(alignment: .bottomTrailing) { if !studio.panelOpen { PanelButton().padding(18) } }
                .overlay(alignment: .bottom) { ClipboardOffer().padding(.bottom, 20) }
                .overlay(alignment: .bottomLeading) { DownloadTray().padding(16) }
                if studio.panelOpen, studio.panelDocked {
                    Divider()
                    StudioPanel().frame(width: 400).background(.background)
                }
            }
        }
        .onAppear { if studio.site.tabs.isEmpty { studio.site.open() } }
    }

    @ViewBuilder private var page: some View {
        if let tab = studio.site.current {
            ZStack {
                WebContainer(webView: tab.webView).id(tab.id)
                if let problem = tab.problem {
                    EmptyState(symbol: "wifi.exclamationmark", title: "This page didn't load", text: problem) {
                        Button("Reload") { tab.reload() }.keyboardShortcut(.defaultAction)
                    }.background(.background)
                }
            }
        } else {
            EmptyState(symbol: "globe", title: "No Venice tab is open", text: "Open Venice to sign in and use every part of the site.") {
                Button("Open Venice") { studio.site.open() }.keyboardShortcut(.defaultAction)
            }
        }
    }
}

struct SiteBar: View {
    @Environment(Studio.self) private var studio
    @State private var query = ""

    var body: some View {
        let site = studio.site
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                if let tab = site.current {
                    ControlGroup {
                        Button("Back", systemImage: "chevron.left") { tab.webView.goBack() }.disabled(!tab.canGoBack)
                        Button("Forward", systemImage: "chevron.right") { tab.webView.goForward() }.disabled(!tab.canGoForward)
                    }.frame(width: 72)
                    if tab.isLoading { Button("Stop", systemImage: "xmark") { tab.webView.stopLoading() } }
                    else { Button("Reload", systemImage: "arrow.clockwise") { tab.reload() } }
                    Button("Venice home", systemImage: "house") { tab.go(to: site.home) }
                    AddressPill(tab: tab)
                }
                Spacer(minLength: 0)
                Button("New tab", systemImage: "plus") { site.open() }
                Toggle(isOn: Binding(get: { studio.panelOpen }, set: { open in withAnimation(.snappy) { studio.panelOpen = open } })) {
                    Label("Studio panel", systemImage: "sidebar.trailing")
                }.toggleStyle(.button).help("Show or hide the studio panel (⌘J)")
            }
            .labelStyle(.iconOnly).buttonStyle(.borderless)
            .padding(.horizontal, 12).frame(height: 40)
            if site.tabs.count > 1 { tabStrip }
            if site.findOpen { findBar }
        }
        .background(.bar)
    }

    private var tabStrip: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 4) {
                ForEach(studio.site.tabs) { tab in
                    let selected = tab.id == studio.site.selected
                    HStack(spacing: 6) {
                        Button { studio.site.selected = tab.id } label: { Text(tab.title).lineLimit(1).frame(maxWidth: 170) }
                        Button("Close tab", systemImage: "xmark") { studio.site.close(tab.id) }.labelStyle(.iconOnly).imageScale(.small)
                    }
                    .buttonStyle(.plain).font(.callout)
                    .padding(.horizontal, 10).padding(.vertical, 5)
                    .background(selected ? Theme.accent.opacity(0.16) : .clear, in: Capsule())
                    .accessibilityAddTraits(selected ? .isSelected : [])
                }
            }.padding(.horizontal, 10).padding(.bottom, 6)
        }
    }

    private var findBar: some View {
        HStack {
            TextField("Find on this page", text: $query).textFieldStyle(.roundedBorder).frame(width: 260).onSubmit { find() }
            Button("Previous", systemImage: "chevron.up") { find(backwards: true) }
            Button("Next", systemImage: "chevron.down") { find() }
            Spacer()
            Button("Done") { studio.site.findOpen = false }
        }.labelStyle(.iconOnly).padding(.horizontal, 12).padding(.bottom, 8)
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
    @Environment(Studio.self) private var studio
    var tab: SiteTab
    var body: some View {
        let named = tab.url?.host().flatMap { $0.isEmpty ? nil : $0 }
        // A page without an address could be written by anyone, so it never gets Venice's name or a lock.
        let host = named ?? (studio.isPractice ? "Practice page" : tab.url == nil ? "Opening" : "No web address")
        let known = tab.trust == "venice" || tab.trust == "signin" || studio.isPractice
        HStack(spacing: 7) {
            Image(systemName: known ? "lock.fill" : "exclamationmark.triangle.fill").imageScale(.small)
                .foregroundStyle(known ? Color.secondary : Theme.warn)
            Text(known || tab.url == nil ? host : "\(host) (not Venice)").lineLimit(1).font(.callout)
        }
        .padding(.horizontal, 12).frame(height: 26)
        .background(alignment: .leading) {
            GeometryReader { box in
                if tab.isLoading { Theme.accent.opacity(0.22).frame(width: box.size.width * tab.progress) }
            }
        }
        .background(.quaternary.opacity(0.6)).clipShape(Capsule())
        .contextMenu { Button("Copy address") { NSPasteboard.general.clearContents(); NSPasteboard.general.setString(tab.url?.absoluteString ?? "", forType: .string) }
            Button("Open in your browser") { if let url = tab.url { NSWorkspace.shared.open(url) } } }
        .help(tab.url?.absoluteString ?? "")
        .accessibilityLabel("Address: \(host)")
    }
}

private struct PanelButton: View {
    @Environment(Studio.self) private var studio
    var body: some View {
        Button { withAnimation(.snappy) { studio.panelOpen = true } } label: {
            Label("Studio", systemImage: "wand.and.rays").font(.headline).padding(.horizontal, 16).padding(.vertical, 10)
        }
        .buttonStyle(.plain).floatingSurface(radius: 22).help("Open the studio panel (⌘J)")
    }
}

/// Appears when code is copied from Venice's page.
struct ClipboardOffer: View {
    @Environment(Studio.self) private var studio
    var body: some View {
        if let offer = studio.clipboard.offer {
            let relay = studio.relay?.state == "waiting_copy"
            HStack(spacing: 12) {
                Image(systemName: relay ? "arrow.triangle.2.circlepath" : "testtube.2").foregroundStyle(Theme.accent)
                VStack(alignment: .leading, spacing: 1) {
                    Text(relay ? "Use this as Venice's answer?" : "You copied \(offer.kind.map(Self.name) ?? "code")").fontWeight(.medium)
                    Text("\(offer.title.map { "\($0), " } ?? "")\(offer.lines) lines").font(.caption).foregroundStyle(.secondary).lineLimit(1)
                }
                Button(relay ? "Use it" : "Test in Lab") {
                    studio.clipboard.offer = nil
                    if relay { studio.captureForRelay(offer.text) }
                    else { studio.labFromText(offer.text, source: ["type": "site"], inPanel: true) }
                }.buttonStyle(.borderedProminent)
                Button("Dismiss", systemImage: "xmark") { studio.clipboard.offer = nil }.labelStyle(.iconOnly).buttonStyle(.borderless)
            }
            .padding(.horizontal, 16).padding(.vertical, 10).floatingSurface(radius: 24)
            .transition(.move(edge: .bottom).combined(with: .opacity))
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
                    if case .failed(let why) = file.state { Text(why).font(.caption).foregroundStyle(.secondary).lineLimit(2).frame(maxWidth: 220, alignment: .leading) }
                }
                if file.opensInLab, let url = file.url { Button("Open in Lab") { studio.site.onOpenInLab(url); dismiss() } }
                if file.state == .done, let url = file.url { Button("Show", systemImage: "folder") { NSWorkspace.shared.activateFileViewerSelecting([url]) }.labelStyle(.iconOnly) }
                Button("Dismiss", systemImage: "xmark") { dismiss() }.labelStyle(.iconOnly).buttonStyle(.borderless)
            }
            .padding(.horizontal, 14).padding(.vertical, 9).floatingSurface(radius: 16)
        }
    }
    private func dismiss() { studio.site.downloads.removeAll { $0.state != .loading } }
}
