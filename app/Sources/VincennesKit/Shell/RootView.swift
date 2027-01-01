import Accessibility
import SwiftUI

/// What is being typed, kept while another section or tab is on screen.
@Observable
final class Drafts {
    var message = ""
    var files: [OutgoingFile] = []
    var goal = ""
    var relayGoal = ""
    var relaySteps = ["", ""]
    var question = ""
    var relayTools: Set<String> = ["calculate", "recall", "look_up"]
    var relayFolder: String?
    /// An answer copied from the site, to be checked.
    var answer = ""
    var answerRequest = ""
    /// One for each media tool.
    var media: [String: String] = [:]
}

public struct RootView: View {
    @Bindable var studio: Studio
    @State private var drafts = Drafts()
    public init(studio: Studio) { self.studio = studio }

    public var body: some View {
        NavigationSplitView {
            Sidebar()
        } detail: {
            Group {
                switch studio.section {
                case .site: SiteView()
                case .chats: ChatsView()
                case .runs: RunsView()
                case .lab: LabView()
                case .media: MediaView()
                case .library: PromptsView()
                case .engines: EnginesView()
                }
            }
            .frame(minWidth: 760, minHeight: 520)
            .navigationTitle(studio.section.title)
        }
        .environment(studio)
        .environment(drafts)
        .tint(Theme.accent)
        .overlay(alignment: .top) { NoticeView().environment(studio).animation(.snappy, value: studio.notice) }
        .overlay { if studio.paletteOpen { CommandPalette().environment(studio).tint(Theme.accent) } }
        .sheet(isPresented: $studio.settingsOpen) { SettingsView().environment(studio).tint(Theme.accent) }
        .task { await studio.start() }
        .onAppear(perform: watchClipboard)
        .onChange(of: studio.handed, initial: true) {
            guard let handed = studio.handed else { return }
            studio.handed = nil
            studio.settingsOpen = false
            switch handed.use {
            case .ask:
                studio.chat = nil
                drafts.message = handed.text
                studio.section = .chats
            case .check:
                drafts.answer = handed.text
                studio.section = .site
                studio.panelTab = .check
                studio.panelOpen = true
            }
        }
        // The palette would stay open behind the sheet.
        .onChange(of: studio.settingsOpen) { if studio.settingsOpen { studio.paletteOpen = false } }
        .onChange(of: studio.notice) {
            if let notice = studio.notice { AccessibilityNotification.Announcement([notice.text, notice.hint].compactMap { $0 }.joined(separator: " ")).post() }
        }
    }

    private func watchClipboard() {
        let clipboard = studio.clipboard
        clipboard.isWatching = { [weak studio] in
            guard let studio, studio.settings.clipboardWatch, studio.section == .site, NSApp.isActive,
                  let view = studio.site.current?.webView, let window = view.window, window.isKeyWindow,
                  let focus = window.firstResponder as? NSView else { return false }
            return focus.isDescendant(of: view)
        }
        clipboard.judge = { [weak studio] text in
            guard let studio, let sniff: Sniff = try? studio.bridge?.callNow("artifact.sniff", ["text": .string(text)]) else { return nil }
            // During a relay any answer counts, even plain words.
            if sniff.kind == nil, studio.relay?.state != "waiting_copy" {
                // Plain words only when something in them is certainly wrong, so that a copy is rarely interrupted.
                guard text.count > 80, let check: AnswerCheck = try? studio.bridge?.callNow("answer.check", ["text": .string(text)]),
                      // Part of an answer may have been copied, so an abrupt end says nothing.
                      let finding = check.findings.first(where: { ["arithmetic", "left_out", "repeats"].contains($0.id) }) else { return nil }
                return ClipboardWatcher.Offer(text: text, kind: nil, title: nil, lines: sniff.lines, finding: finding.title)
            }
            return ClipboardWatcher.Offer(text: text, kind: sniff.kind, title: sniff.title, lines: sniff.lines)
        }
        clipboard.start()
    }
}

struct Sidebar: View {
    @Environment(Studio.self) private var studio
    var body: some View {
        @Bindable var studio = studio
        List(selection: Binding(get: { studio.section }, set: { if let place = $0 { studio.section = place } })) {
            ForEach(Place.allCases) { place in
                Label(place.title, systemImage: place.symbol).badge(badge(place)).tag(place)
            }
        }
        .navigationSplitViewColumnWidth(min: 170, ideal: 190, max: 220)
        .safeAreaInset(edge: .bottom) {
            VStack(alignment: .leading, spacing: 10) {
                if studio.isPractice {
                    Label("Practice mode: answers are made up", systemImage: "theatermasks").font(.caption).foregroundStyle(Theme.accent).fixedSize(horizontal: false, vertical: true)
                }
                if studio.hasKey {
                    HStack { Text("API today"); Spacer(); Text("\(Format.usd(studio.spend.usd)) of \(Format.usd(studio.settings.dailyLimitUsd))").monospacedDigit() }.font(.caption).foregroundStyle(Theme.quiet)
                    SpendBar(part: studio.spend.usd / max(studio.settings.dailyLimitUsd, 0.01))
                }
                Button { studio.settingsOpen = true } label: {
                    Label("Settings", systemImage: "gearshape").frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                }.buttonStyle(.plain).help("Settings (⌘,)")
            }.padding(14)
        }
    }
    private func badge(_ place: Place) -> Int {
        switch place {
        case .runs: studio.runs.filter { $0.status == "waiting" }.count
        case .lab: studio.testing.count
        case .media: studio.jobs.filter { $0.status == "working" || $0.status == "queued" }.count
        default: 0
        }
    }
}

struct NoticeView: View {
    @Environment(Studio.self) private var studio
    var body: some View {
        if let notice = studio.notice {
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: notice.isError ? "exclamationmark.triangle.fill" : "checkmark.circle.fill").foregroundStyle(notice.isError ? Theme.warn : Theme.good)
                VStack(alignment: .leading, spacing: 3) {
                    Text(notice.text).fontWeight(.medium)
                    if let hint = notice.hint { Text(hint).font(.callout).foregroundStyle(Theme.quiet) }
                }.fixedSize(horizontal: false, vertical: true)
                Button("Dismiss", systemImage: "xmark") { studio.notice = nil }.quietIcon("Dismiss")
            }
            .padding(14).frame(maxWidth: 520).floatingSurface(radius: 16).padding(.top, 14)
            .transition(.move(edge: .top).combined(with: .opacity))
            .accessibilityElement(children: .combine)
        }
    }
}

/// ⇧⌘K (Venice's own site uses ⌘K): go anywhere, find anything.
struct CommandPalette: View {
    @Environment(Studio.self) private var studio
    @State private var query = ""
    @State private var hits: [SearchHit] = []
    @State private var index = 0
    @FocusState private var focused: Bool

    private struct Item: Identifiable { var id: String; var title: String; var detail: String; var symbol: String; var run: @MainActor () -> Void }

    private var items: [Item] {
        var list = Place.allCases.map { place in Item(id: place.rawValue, title: place.title, detail: "⌘\(place.shortcut.character)", symbol: place.symbol) { studio.section = place } }
        list += [
            Item(id: "new-chat", title: "New API chat", detail: "⌘N", symbol: "square.and.pencil") { studio.chat = nil; studio.section = .chats },
            Item(id: "new-run", title: "New run", detail: "⇧⌘N", symbol: "plus") { studio.run = nil; studio.newRunOpen = true; studio.section = .runs },
            Item(id: "relay", title: "Start a guided relay", detail: "Venice", symbol: "arrow.triangle.2.circlepath") { studio.section = .site; studio.panelTab = .relay; studio.relayJob = .build; studio.panelOpen = true },
            Item(id: "tab", title: "New Venice tab", detail: "⌘T", symbol: "plus.square.on.square") { studio.section = .site; studio.site.open() },
            Item(id: "boosted", title: "Ask on Venice with a boost", detail: "Venice", symbol: "bolt.fill") { studio.section = .site; studio.panelTab = .relay; studio.relayJob = .answer; studio.panelOpen = true },
            Item(id: "clip", title: "Test the code on the clipboard", detail: "Artifact Lab", symbol: "testtube.2") {
                studio.labFromText(NSPasteboard.general.string(forType: .string) ?? "", source: ["type": "manual"], inPanel: false)
            },
            Item(id: "settings", title: "Settings", detail: "⌘,", symbol: "gearshape") { studio.settingsOpen = true },
        ]
        if !query.isEmpty { list = list.filter { $0.title.localizedCaseInsensitiveContains(query) } }
        return list + hits.map { hit in
            Item(id: "\(hit.type)-\(hit.id)", title: hit.title, detail: hit.snippet, symbol: ["chat": "bubble.left", "artifact": "testtube.2", "run": "point.3.connected.trianglepath.dotted"][hit.type] ?? "text.book.closed") {
                switch hit.type {
                case "chat": studio.openChat(hit.id)
                case "artifact": studio.openArtifact(hit.id)
                case "run": studio.openRun(hit.id)
                default: studio.section = .library
                }
            }
        }
    }

    var body: some View {
        let shown = Array(items.prefix(14))
        ZStack(alignment: .top) {
            Color.black.opacity(0.18).ignoresSafeArea().onTapGesture { close() }
            VStack(spacing: 0) {
                TextField("Go to or search", text: $query).textFieldStyle(.plain).font(.title3).focused($focused).padding(16)
                    .onSubmit { if shown.indices.contains(index) { choose(shown[index]) } }
                    .onKeyPress(.downArrow) { index = min(index + 1, max(shown.count - 1, 0)); return .handled }
                    .onKeyPress(.upArrow) { index = max(index - 1, 0); return .handled }
                    .onKeyPress(.escape) { close(); return .handled }
                Divider()
                ScrollViewReader { proxy in
                    ScrollView {
                        VStack(spacing: 2) {
                            ForEach(Array(shown.enumerated()), id: \.element.id) { position, item in
                                Button { choose(item) } label: {
                                    HStack(spacing: 12) {
                                        Image(systemName: item.symbol).frame(width: 20).foregroundStyle(Theme.accent)
                                        Text(item.title).lineLimit(1)
                                        Spacer()
                                        Text(item.detail).font(.callout).foregroundStyle(Theme.quiet).lineLimit(1).frame(maxWidth: 240, alignment: .trailing)
                                    }.padding(.horizontal, 12).padding(.vertical, 8)
                                        .background(position == index ? Theme.accent.opacity(0.18) : .clear, in: RoundedRectangle(cornerRadius: 8)).contentShape(Rectangle())
                                }.buttonStyle(.plain).accessibilityAddTraits(position == index ? .isSelected : [])
                            }
                            if shown.isEmpty { Text("Nothing matches “\(query)”.").foregroundStyle(Theme.quiet).padding(20) }
                        }.padding(8)
                    }
                    .frame(maxHeight: 430)
                    .onChange(of: index) { if shown.indices.contains(index) { proxy.scrollTo(shown[index].id) } }
                }
            }.frame(width: 600).floatingSurface().padding(.top, 70)
        }
        .onAppear { focused = true }
        .task(id: query) {
            index = 0
            guard query.count > 1, let bridge = studio.bridge else { hits = []; return }
            try? await Task.sleep(nanoseconds: 150_000_000)
            if !Task.isCancelled { hits = (try? await bridge.call("search", ["query": .string(query)])) ?? [] }
        }
    }
    private func close() { studio.paletteOpen = false }
    private func choose(_ item: Item) { close(); item.run() }
}
