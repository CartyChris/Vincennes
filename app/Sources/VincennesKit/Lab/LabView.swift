import AppKit
import SwiftUI
import WebKit

struct LabView: View {
    @Environment(Studio.self) private var studio
    @State private var query = ""
    @State private var creating = false
    @State private var dropping = false

    var body: some View {
        HSplitView {
            list.frame(minWidth: 210, idealWidth: 240, maxWidth: 340)
            Group {
                if let artifact = studio.artifact { ArtifactBench(artifact: artifact).id(artifact.id) } else { empty }
            }.frame(minWidth: 520, maxWidth: .infinity, maxHeight: .infinity)
        }
        .dropDestination(for: URL.self) { urls, _ in
            guard let url = urls.first else { return false }
            studio.importFile(url)
            return true
        } isTargeted: { dropping = $0 }
        .overlay { if dropping { RoundedRectangle(cornerRadius: 12).strokeBorder(Theme.accent, lineWidth: 3).padding(6).allowsHitTesting(false) } }
        .sheet(isPresented: $creating) { NewArtifactSheet() }
    }

    private var list: some View {
        VStack(spacing: 0) {
            HStack {
                TextField("Search", text: $query).textFieldStyle(.roundedBorder)
                Button("New artifact", systemImage: "plus") { creating = true }.labelStyle(.iconOnly).buttonStyle(.borderless)
            }.padding(10)
            List(selection: Binding(get: { studio.artifact?.id }, set: { id in if let id { studio.openArtifact(id) } })) {
                ForEach(studio.artifacts.filter { query.isEmpty || $0.title.localizedCaseInsensitiveContains(query) }) { artifact in
                    HStack(spacing: 8) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(artifact.title).lineLimit(1)
                            Text("\(Self.kinds[artifact.kind] ?? artifact.kind), version \(artifact.current)").font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        if studio.testing.contains(artifact.id) { ProgressView().controlSize(.mini) }
                        else if let report = artifact.currentReport { StatusDot(status: report.passed ? "pass" : "fail") }
                    }
                    .tag(artifact.id)
                    .contextMenu { Button("Delete", role: .destructive) { delete(artifact) } }
                }
            }.listStyle(.sidebar)
        }
    }

    private var empty: some View {
        EmptyState(symbol: "testtube.2", title: "Test what Venice writes", text: "Drop a file here, paste code, or copy code from a Venice chat. Each artifact runs closed off from your Venice sign-in and from the network.") {
            Button("Paste code") { creating = true }.keyboardShortcut(.defaultAction)
        }
    }

    private func delete(_ artifact: Artifact) {
        studio.act { bridge in
            try await bridge.run("artifact.delete", ["id": .string(artifact.id)])
            if studio.artifact?.id == artifact.id { studio.artifact = nil }
            await studio.reloadArtifacts()
        }
    }

    static let kinds = ["html": "Web page", "react": "React", "svg": "SVG", "markdown": "Document", "js": "JavaScript", "css": "Stylesheet", "json": "JSON", "text": "Text"]
}

private struct NewArtifactSheet: View {
    @Environment(Studio.self) private var studio
    @Environment(\.dismiss) private var dismiss
    @State private var text = NSPasteboard.general.string(forType: .string).flatMap { $0.contains("<") || $0.contains("```") ? $0 : nil } ?? ""
    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Test some code").font(.title2.bold())
            PromptBox(text: $text, placeholder: "Paste a page, a component or a whole answer with code in it", minHeight: 260, maxHeight: 420).font(.system(.body, design: .monospaced))
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Test it") { studio.labFromText(text, source: ["type": "manual"], inPanel: false); dismiss() }.keyboardShortcut(.defaultAction).disabled(text.isEmpty)
            }
        }.padding(20).frame(width: 640)
    }
}

/// Preview, code, versions and results for one artifact.
struct ArtifactBench: View {
    @Environment(Studio.self) private var studio
    var artifact: Artifact
    enum Side: String, CaseIterable { case preview = "Preview", code = "Code", changes = "Changes" }
    enum Device: String, CaseIterable {
        case fit = "Fit", phone = "Phone", tablet = "Tablet", desktop = "Desktop"
        var width: CGFloat? { switch self { case .fit: nil; case .phone: 375; case .tablet: 768; case .desktop: 1280 } }
    }
    @State private var side: Side = .preview
    @State private var device: Device = .fit
    @State private var version: Int?
    @State private var files: [String: String] = [:]
    @State private var saved: [String: String] = [:]
    @State private var file = ""
    @State private var diffs: [FileDiff] = []
    @State private var reload = 0

    private var shown: Int { version ?? artifact.current }

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            HSplitView {
                Group {
                    switch side {
                    case .preview: LabPreview(artifact: artifact, version: shown, width: device.width).id("\(artifact.id)-\(shown)-\(reload)-\(studio.settings.labNetwork)")
                    case .code: code
                    case .changes: changes
                    }
                }.frame(minWidth: 320, maxWidth: .infinity, maxHeight: .infinity)
                ScrollView { VerdictView(artifact: artifact, version: shown).padding(14) }.frame(minWidth: 250, idealWidth: 300, maxWidth: 420)
            }
        }
        .task(id: "\(artifact.id)-\(shown)-\(artifact.versions.count)") { await load() }
    }

    private var header: some View {
        HStack(spacing: 12) {
            Text(artifact.title).font(.title3.weight(.semibold)).lineLimit(1)
            Picker("Version", selection: Binding(get: { shown }, set: { version = $0 == artifact.current ? nil : $0 })) {
                ForEach(artifact.versions.reversed(), id: \.number) { item in
                    Text("Version \(item.number)\(item.note.isEmpty ? "" : ": \(item.note.prefix(40))")").tag(item.number)
                }
            }.labelsHidden().frame(maxWidth: 200)
            if version != nil { Button("Make current") { restore() } }
            Spacer()
            Picker("View", selection: $side) { ForEach(Side.allCases, id: \.self) { Text($0.rawValue).tag($0) } }.pickerStyle(.segmented).labelsHidden().frame(width: 220)
            if side == .preview {
                Picker("Size", selection: $device) { ForEach(Device.allCases, id: \.self) { Text($0.rawValue).tag($0) } }.labelsHidden().frame(width: 100)
                Button("Restart", systemImage: "arrow.clockwise") { reload += 1 }.labelStyle(.iconOnly).help("Start the artifact again")
            }
            Menu("More", systemImage: "ellipsis.circle") {
                Button("Save as a web page…") { export() }
                Button("Copy code") { copy() }
                Toggle("Allow code from public CDNs", isOn: Binding(get: { studio.settings.labNetwork == "cdn" }, set: { studio.change(["lab_network": $0 ? "cdn" : "none"]) }))
            }.labelStyle(.iconOnly).menuIndicator(.hidden).fixedSize()
        }.padding(.horizontal, 14).padding(.vertical, 10)
    }

    private var code: some View {
        VStack(spacing: 0) {
            HStack {
                if files.count > 1 { Picker("File", selection: $file) { ForEach(files.keys.sorted(), id: \.self) { Text($0).tag($0) } }.labelsHidden().frame(maxWidth: 260) }
                else { Text(file).foregroundStyle(.secondary) }
                Spacer()
                if files != saved {
                    Button("Undo changes") { files = saved }
                    Button("Save and test") { studio.saveArtifact(files, note: "Edited by hand"); saved = files; version = nil }.buttonStyle(.borderedProminent).keyboardShortcut("s")
                }
            }.padding(10)
            Divider()
            CodeEditor(text: Binding(get: { files[file] ?? "" }, set: { files[file] = $0 }))
        }
    }

    @ViewBuilder private var changes: some View {
        if shown <= 1 || diffs.isEmpty { EmptyState(symbol: "plus.forwardslash.minus", title: "No earlier version", text: "Changes from the version before show here.") {} }
        else {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    ForEach(diffs, id: \.path) { diff in
                        Text(diff.path).font(.headline)
                        VStack(alignment: .leading, spacing: 0) {
                            ForEach(Array(diff.unified.components(separatedBy: "\n").prefix(2000).enumerated()), id: \.offset) { _, line in
                                Text(line.isEmpty ? " " : line).font(.system(size: 12, design: .monospaced)).frame(maxWidth: .infinity, alignment: .leading)
                                    .background(line.hasPrefix("+") ? Theme.good.opacity(0.14) : line.hasPrefix("-") ? Theme.bad.opacity(0.14) : .clear)
                            }
                        }.textSelection(.enabled)
                    }
                }.padding(14)
            }
        }
    }

    private func load() async {
        guard let bridge = studio.bridge else { return }
        let id: JSONValue = .string(artifact.id)
        let fetched: [String: String] = (try? await bridge.call("artifact.files", ["id": id, "version": .number(Double(shown))])) ?? [:]
        // An older request can finish late, and what is being typed isn't replaced.
        guard !Task.isCancelled else { return }
        if version == nil, files != saved, !saved.isEmpty { return }
        files = fetched
        saved = fetched
        if fetched[file] == nil { file = fetched[artifact.entry] == nil ? (fetched.keys.sorted().first ?? "") : artifact.entry }
        let changed: [FileDiff] = shown > 1 ? ((try? await bridge.call("artifact.diff", ["id": id, "a": .number(Double(shown - 1)), "b": .number(Double(shown))])) ?? []) : []
        if !Task.isCancelled { diffs = changed }
    }
    private func restore() {
        studio.act { bridge in
            studio.artifact = try await bridge.call("artifact.restore", ["id": .string(artifact.id), "version": .number(Double(shown))])
            version = nil
            await studio.reloadArtifacts()
        }
    }
    private func copy() {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(files[file] ?? "", forType: .string)
    }
    private func export() {
        studio.act { bridge in
            let page: ExportedPage = try await bridge.call("artifact.export_html", ["id": .string(artifact.id), "version": .number(Double(shown))])
            let panel = NSSavePanel()
            panel.nameFieldStringValue = page.filename
            guard panel.runModal() == .OK, let url = panel.url else { return }
            try page.html.write(to: url, atomically: true, encoding: .utf8)
            studio.say("Saved \(url.lastPathComponent).")
        }
    }
}

/// A live artifact with its console.
struct LabPreview: View {
    @Environment(Studio.self) private var studio
    var artifact: Artifact
    var version: Int
    var width: CGFloat?
    @State private var stage: LabStage?
    @State private var session: String?
    @State private var problem: String?
    @State private var consoleOpen = false

    var body: some View {
        VStack(spacing: 0) {
            ZStack {
                Color(nsColor: .underPageBackgroundColor)
                if let stage { WebContainer(webView: stage.webView).frame(maxWidth: width ?? .infinity).shadow(radius: width == nil ? 0 : 6) }
                else if let problem { EmptyState(symbol: "exclamationmark.triangle", title: "The Lab didn't open this", text: problem) {} }
                else { ProgressView() }
            }.clipped()
            if let stage { console(stage) }
        }
        .task { await open() }
        .onDisappear { close() }
    }

    private func console(_ stage: LabStage) -> some View {
        let problems = stage.logs.filter(\.isProblem).count
        return VStack(spacing: 0) {
            Divider()
            Button { consoleOpen.toggle() } label: {
                HStack {
                    Image(systemName: consoleOpen ? "chevron.down" : "chevron.right").imageScale(.small)
                    Text("Console")
                    Text(problems > 0 ? "\(problems) \(problems == 1 ? "problem" : "problems")" : stage.logs.isEmpty ? "quiet" : "\(stage.logs.count) lines").foregroundStyle(problems > 0 ? Theme.bad : .secondary)
                    Spacer()
                }.contentShape(Rectangle())
            }.buttonStyle(.plain).font(.callout).padding(.horizontal, 12).padding(.vertical, 7)
            if consoleOpen {
                Divider()
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 4) {
                        ForEach(stage.logs) { log in
                            HStack(alignment: .top) {
                                Text(log.text).foregroundStyle(log.isProblem ? Theme.bad : log.level == "console.warn" || log.level == "blocked" ? Theme.warn : .primary)
                                Spacer()
                                if let line = log.line { Text("line \(line)").foregroundStyle(.secondary) }
                            }
                        }
                    }.font(.system(size: 11.5, design: .monospaced)).textSelection(.enabled).padding(10)
                }.frame(height: 150)
            }
        }.background(.background)
    }

    private func open() async {
        guard let bridge = studio.bridge, let scripts = studio.scripts else { problem = CoreFailure.unavailable.message; return }
        do {
            let opening: LabOpening = try await bridge.call("lab.open", ["artifact": .string(artifact.id), "version": .number(Double(version))])
            session = opening.session
            let made = try await LabStage.make(opening: opening, scripts: scripts, bridge: bridge)
            if Task.isCancelled { made.close(); return }
            stage = made
            made.load()
        } catch { problem = error.localizedDescription }
    }
    private func close() {
        stage?.close()
        stage = nil
        if let session { studio.act { try await $0.run("lab.close", ["session": .string(session)]) } }
    }
}

struct VerdictView: View {
    @Environment(Studio.self) private var studio
    var artifact: Artifact
    var version: Int

    var body: some View {
        let report = artifact.versions.first { $0.number == version }?.report
        VStack(alignment: .leading, spacing: 12) {
            if studio.testing.contains(artifact.id) {
                HStack { ProgressView().controlSize(.small); Text("Testing in a clean window") }
            } else if let report {
                HStack(alignment: .firstTextBaseline) {
                    Label(report.headline, systemImage: report.passed ? "checkmark.seal.fill" : "xmark.seal.fill")
                        .font(.title3.weight(.semibold)).foregroundStyle(report.passed ? Theme.good : Theme.bad)
                    Spacer()
                    Text("\(report.score) of 100").foregroundStyle(.secondary).monospacedDigit()
                }
                if !report.passed, version == artifact.current {
                    HStack {
                        Button("Fix in Venice", systemImage: "arrow.left.to.line") { studio.repairOnSite(artifact) }.help("Writes a message with the failures for your own Venice chat")
                        Button("Fix with the API", systemImage: "bolt.horizontal") { studio.repairWithAPI(artifact) }.help("Repairs and tests again by itself, billed to your API balance")
                    }.controlSize(.small)
                }
                ForEach(report.checks) { check in CheckRow(check: check) }
                Button("Test again") { studio.test(artifact, version: version) }.controlSize(.small)
            } else {
                Text("Not tested yet").font(.title3.weight(.semibold))
                Text("The Lab opens it in a clean window, presses its controls and checks it at three widths.").foregroundStyle(.secondary)
                Button("Test it") { studio.test(artifact, version: version) }.buttonStyle(.borderedProminent)
            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct CheckRow: View {
    var check: Check
    @State private var open = false
    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            Button { open.toggle() } label: {
                HStack(alignment: .top, spacing: 8) {
                    StatusDot(status: check.status)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(check.title).fontWeight(.medium)
                        if !check.detail.isEmpty { Text(check.detail).font(.callout).foregroundStyle(.secondary).multilineTextAlignment(.leading).lineLimit(open ? nil : 3) }
                    }
                    Spacer(minLength: 0)
                    if !check.items.isEmpty { Image(systemName: open ? "chevron.up" : "chevron.down").imageScale(.small).foregroundStyle(.secondary) }
                }.contentShape(Rectangle())
            }.buttonStyle(.plain)
            if open { ForEach(Array(check.items.enumerated()), id: \.offset) { _, item in Text(item).font(.system(size: 11.5, design: .monospaced)).textSelection(.enabled).padding(.leading, 24) } }
        }
    }
}

/// Plain-text code editor with light colouring.
struct CodeEditor: NSViewRepresentable {
    @Binding var text: String

    func makeCoordinator() -> Coordinator { Coordinator(self) }
    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        guard let view = scroll.documentView as? NSTextView else { return scroll }
        view.delegate = context.coordinator
        view.isRichText = false
        view.allowsUndo = true
        view.usesFindBar = true
        view.font = .monospacedSystemFont(ofSize: 12.5, weight: .regular)
        view.isAutomaticQuoteSubstitutionEnabled = false
        view.isAutomaticDashSubstitutionEnabled = false
        view.isAutomaticTextReplacementEnabled = false
        view.isAutomaticSpellingCorrectionEnabled = false
        view.isContinuousSpellCheckingEnabled = false
        view.textContainerInset = NSSize(width: 8, height: 10)
        view.setAccessibilityLabel("Code")
        return scroll
    }
    func updateNSView(_ scroll: NSScrollView, context: Context) {
        context.coordinator.parent = self
        guard let view = scroll.documentView as? NSTextView, view.string != text else { return }
        view.string = text
        Coordinator.colour(view)
    }

    final class Coordinator: NSObject, NSTextViewDelegate {
        var parent: CodeEditor
        init(_ parent: CodeEditor) { self.parent = parent }
        func textDidChange(_ notification: Notification) {
            guard let view = notification.object as? NSTextView else { return }
            parent.text = view.string
            Self.colour(view)
        }
        private static let rules: [(NSRegularExpression, NSColor)] = [
            (#"\b(const|let|var|function|return|if|else|for|while|import|from|export|default|class|new|async|await|true|false|null|undefined)\b"#, NSColor.systemPurple),
            (#"</?[A-Za-z][\w.-]*|/?>"#, NSColor.systemBlue),
            (#""(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|`(?:[^`\\]|\\.)*`"#, NSColor.systemRed),
            (#"/\*[\s\S]*?\*/|<!--[\s\S]*?-->|(?<!:)//[^\n]*"#, NSColor.secondaryLabelColor),
        ].compactMap { pattern, colour in (try? NSRegularExpression(pattern: pattern)).map { ($0, colour) } }

        @MainActor static func colour(_ view: NSTextView) {
            guard let storage = view.textStorage, let font = view.font else { return }
            let all = NSRange(location: 0, length: storage.length)
            storage.beginEditing()
            storage.setAttributes([.font: font, .foregroundColor: NSColor.labelColor], range: all)
            // Colouring long files on every key press would lag; plain text is fine there.
            if storage.length < 60_000 {
                for (regex, colour) in rules { regex.enumerateMatches(in: storage.string, range: all) { match, _, _ in if let match { storage.addAttribute(.foregroundColor, value: colour, range: match.range) } } }
            }
            storage.endEditing()
        }
    }
}
