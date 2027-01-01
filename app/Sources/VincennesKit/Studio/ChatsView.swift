import SwiftUI
import UniformTypeIdentifiers

struct ChatsView: View {
    @Environment(Studio.self) private var studio
    @State private var query = ""
    @State private var doomed: ChatSummary?
    var body: some View {
        let shown = studio.chats.filter { query.isEmpty || $0.title.localizedCaseInsensitiveContains(query) || $0.preview.localizedCaseInsensitiveContains(query) }
        HSplitView {
            VStack(spacing: 0) {
                HStack {
                    TextField("Search", text: $query).textFieldStyle(.roundedBorder)
                    Button("New chat", systemImage: "square.and.pencil") { studio.chat = nil }.quietIcon("New chat (⌘N)")
                }.padding(.horizontal, 10).frame(height: 44)
                Divider()
                List(selection: Binding(get: { studio.chat?.id }, set: { if let id = $0 { studio.openChat(id) } })) {
                    ForEach(shown) { chat in
                        VStack(alignment: .leading, spacing: 2) {
                            HStack {
                                Text(chat.title).lineLimit(1)
                                Spacer()
                                if chat.pinned { Image(systemName: "pin.fill").imageScale(.small).opacity(0.8) }
                                Text(Format.when(chat.updatedAt)).rowDetail()
                            }
                            Text(Self.snippet(chat.preview)).lineLimit(1).rowDetail()
                        }
                        .padding(.vertical, 3)
                        .listRowSeparator(.hidden)
                        .tag(chat.id)
                        .contextMenu {
                            Button(chat.pinned ? "Unpin" : "Pin") { pin(chat) }
                            Button("Delete", role: .destructive) { doomed = chat }
                        }
                    }
                }
                .listStyle(.inset).tint(Theme.prominent).twoLineRows()
                .overlay { if shown.isEmpty { Text(query.isEmpty ? "No chats yet" : "No matches").foregroundStyle(Theme.quiet) } }
            }.frame(minWidth: 190, idealWidth: 240, maxWidth: 260)
            ChatDetail().frame(minWidth: 480, maxWidth: .infinity, maxHeight: .infinity)
        }
        .confirmDelete($doomed, name: { $0.title }) { studio.deleteChat($0.id) }
    }
    /// The words before any code, because raw code makes a poor preview.
    static func snippet(_ preview: String) -> String {
        let words = preview.components(separatedBy: "```")[0].trimmingCharacters(in: .whitespacesAndNewlines)
        return words.isEmpty ? (preview.isEmpty ? "Empty" : "Code") : words
    }
    private func pin(_ chat: ChatSummary) {
        studio.act { bridge in
            let _: Chat = try await bridge.call("chat.update", ["id": .string(chat.id), "pinned": .bool(!chat.pinned)])
            studio.chats = try await bridge.call("chat.list")
        }
    }
}

private struct ChatDetail: View {
    @Environment(Studio.self) private var studio
    @State private var optionsOpen = false

    var body: some View {
        VStack(spacing: 0) {
            if let chat = studio.chat {
                header(chat)
                Divider()
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 22) {
                            ForEach(chat.messages) { message in MessageView(message: message, isLast: message.id == chat.messages.last?.id).id(message.id) }
                            Color.clear.frame(height: 1).id("end")
                        }.padding(.horizontal, 28).padding(.vertical, 22).frame(maxWidth: 860).frame(maxWidth: .infinity)
                    }
                    .defaultScrollAnchor(.bottom)
                    .onChange(of: chat.messages.count) { withAnimation { proxy.scrollTo("end", anchor: .bottom) } }
                }.id(chat.id) // Another chat starts at its own end.
            } else {
                EmptyState(symbol: "bubble.left.and.bubble.right", title: studio.hasKey || !studio.canAsk ? "Chat through Venice's API" : "Chat with a model on this Mac",
                           text: studio.canAsk ? "Pick any model, give it tools or a folder, attach files, and send code straight to the Lab." : "Add your Venice API key, or start a model on this Mac. The Venice tab works without either.") {
                    if !studio.canAsk {
                        Button("Add API key") { studio.settingsOpen = true }.keyboardShortcut(.defaultAction).primaryAction()
                        Button("Use a model on this Mac") { studio.section = .engines }
                    }
                }
            }
            if studio.canAsk || studio.chat != nil { ChatComposer() }
        }
    }

    private func header(_ chat: Chat) -> some View {
        HStack {
            Text(chat.title).font(.title3.weight(.semibold)).lineLimit(1).help(chat.title)
            Spacer()
            Text(isFree(chat) ? "On this Mac" : "API chat").font(.callout).foregroundStyle(Theme.quiet)
                .help(isFree(chat) ? "This chat doesn't use your Venice key." : "This chat uses your API key. It doesn't appear on Venice's site.")
            Button("Chat settings", systemImage: "slider.horizontal.3") { optionsOpen.toggle() }.quietIcon("Chat settings")
                .popover(isPresented: $optionsOpen, arrowEdge: .bottom) { ChatSettings(chat: chat).frame(width: 340) }
            Button("Export", systemImage: "square.and.arrow.up") { export(chat) }.quietIcon("Export as Markdown")
        }.padding(.leading, 20).padding(.trailing, 12).frame(height: 44)
    }

    private func isFree(_ chat: Chat) -> Bool {
        let model = chat.model ?? studio.settings.defaultModel
        return studio.models.first { $0.id == model }?.isFree ?? false
    }

    private func export(_ chat: Chat) {
        struct Export: Codable, Sendable { var markdown: String }
        studio.act { bridge in
            let export: Export = try await bridge.call("chat.export", ["id": .string(chat.id)])
            let panel = NSSavePanel()
            panel.nameFieldStringValue = "\(chat.title.prefix(60)).md"
            guard panel.runModal() == .OK, let url = panel.url else { return }
            try export.markdown.write(to: url, atomically: true, encoding: .utf8)
        }
    }
}

private struct ChatSettings: View {
    @Environment(Studio.self) private var studio
    var chat: Chat
    @State private var system = ""
    @State private var options = ChatOptions()
    var body: some View {
        Form {
            TextField("Instructions", text: $system, prompt: Text("How the model should behave"), axis: .vertical).lineLimit(3...8)
            Picker("Web search", selection: $options.webSearch) { Text("Off").tag("off"); Text("When useful").tag("auto"); Text("Always").tag("on") }
            Picker("Thinking", selection: $options.reasoningEffort) {
                Text("Model's choice").tag(String?.none)
                ForEach(["none", "low", "medium", "high", "max"], id: \.self) { Text($0.capitalized).tag(String?.some($0)) }
            }
            LabeledContent("Temperature") {
                HStack {
                    Toggle("Set", isOn: Binding(get: { options.temperature != nil }, set: { options.temperature = $0 ? 0.7 : nil })).labelsHidden()
                    if options.temperature != nil {
                        Slider(value: Binding(get: { options.temperature ?? 0.7 }, set: { options.temperature = ($0 * 10).rounded() / 10 }), in: 0...2)
                        Text(String(format: "%.1f", options.temperature ?? 0.7)).monospacedDigit()
                    }
                }
            }
            if let slug = options.characterSlug { LabeledContent("Character") { HStack { Text(slug); Button("Remove") { options.characterSlug = nil } } } }
        }
        .formStyle(.grouped)
        .onAppear { system = chat.system ?? ""; options = chat.options }
        .onDisappear {
            if system != (chat.system ?? "") || options != chat.options {
                studio.updateChat(["system": system.isEmpty ? .null : .string(system), "options": options.json])
            }
        }
    }
}

private struct MessageView: View {
    @Environment(Studio.self) private var studio
    var message: Message
    var isLast: Bool
    @State private var showThinking = false
    @State private var check: AnswerCheck?
    @State private var checking = false

    var body: some View {
        if message.role == "user" {
            VStack(alignment: .trailing, spacing: 6) {
                if !message.attachments.isEmpty {
                    ScrollView(.horizontal, showsIndicators: false) { HStack { ForEach(message.attachments, id: \.self) { file in Label("\(file.name), \(Format.bytes(file.bytes))", systemImage: "paperclip").font(.caption).padding(6).background(.quaternary, in: Capsule()) } } }.fixedSize(horizontal: message.attachments.count < 3, vertical: false)
                }
                Text(message.text).textSelection(.enabled).padding(.horizontal, 14).padding(.vertical, 10)
                    .background(Theme.accent.opacity(0.15), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }.frame(maxWidth: .infinity, alignment: .trailing).padding(.leading, 80)
        } else {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 8) {
                    Text(studio.modelName(message.model)).font(.caption.weight(.semibold)).foregroundStyle(Theme.quiet)
                    if message.status == "streaming" { ProgressView().controlSize(.mini) }
                }
                if !message.reasoning.isEmpty {
                    DisclosureGroup(isExpanded: $showThinking) {
                        Text(message.reasoning).font(.callout).foregroundStyle(Theme.quiet).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
                    } label: { Text("Thinking").font(.callout).foregroundStyle(Theme.quiet) }
                }
                if !message.text.isEmpty {
                    MarkdownText(text: message.text) { language, code in
                        studio.labFromText("```\(language)\n\(code)\n```", source: ["type": "chat", "message": .string(message.id)], inPanel: false)
                    }
                }
                if let id = message.run { AnswerRun(id: id, live: message.status == "streaming") }
                if let error = message.error {
                    Label { VStack(alignment: .leading) { Text(error.message); if let hint = error.hint { Text(hint).foregroundStyle(Theme.quiet) } } } icon: { Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.warn) }.card(padding: 10)
                }
                ForEach(message.artifacts, id: \.self) { id in ArtifactChip(id: id) }
                if !message.citations.isEmpty { sources }
                if let used = message.used { UsedLine(used: used) }
                if let check { checked(check) }
                if message.status != "streaming" { footer }
            }.frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var sources: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("Sources").font(.caption.weight(.semibold)).foregroundStyle(Theme.quiet)
            ForEach(message.citations, id: \.self) { source in
                if let url = URL(string: source.url), url.scheme == "https" { Link(source.title.isEmpty ? (url.host() ?? source.url) : source.title, destination: url).font(.callout).help(source.url) }
            }
        }
    }

    private var footer: some View {
        HStack(spacing: 4) {
            Button("Copy", systemImage: "doc.on.doc") { NSPasteboard.general.clearContents(); NSPasteboard.general.setString(message.text, forType: .string) }.quietIcon("Copy this answer")
            Button("Branch from here", systemImage: "arrow.triangle.branch") { branch() }.quietIcon("Start a new chat from here")
            Button("Check this answer", systemImage: "checkmark.shield") { criticise() }.quietIcon("Have another model look for mistakes").disabled(checking)
            if checking { ProgressView().controlSize(.mini) }
            if isLast { Button("Try again", systemImage: "arrow.clockwise") { retry() }.quietIcon("Try again") }
            if message.status == "stopped" { Text("Stopped").foregroundStyle(Theme.quiet) }
            Spacer()
            if let cost = message.costUsd { Text(Format.usd(cost)).foregroundStyle(Theme.quiet).help("What this answer cost") }
        }.font(.callout).padding(.leading, -6)
    }

    private func checked(_ check: AnswerCheck) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            CheckResult(check: check)
            HStack {
                if isLast, let next = check.followUp {
                    Button("Ask for the fixes") {
                        self.check = nil
                        Task { _ = await studio.send(next) }
                    }
                }
                Button("Close") { self.check = nil }
            }.controlSize(.small)
        }.card(padding: 12)
    }
    private func criticise() {
        let messages = studio.chat?.messages ?? []
        let place = messages.firstIndex { $0.id == message.id } ?? 0
        let asked = messages.prefix(place).last { $0.role == "user" }?.text ?? ""
        checking = true
        studio.act { bridge in
            defer { checking = false }
            check = try await bridge.callAsync("answer.critique", ["request": .string(asked), "text": .string(message.text)])
        }
    }

    private func branch() {
        guard let id = studio.chat?.id else { return }
        studio.act { bridge in
            studio.chat = try await bridge.call("chat.branch", ["id": .string(id), "message": .string(message.id)])
            studio.chats = try await bridge.call("chat.list")
        }
    }
    private func retry() {
        guard let id = studio.chat?.id else { return }
        studio.act { bridge in
            let _: SentPair = try await bridge.call("chat.retry", ["id": .string(id)])
            let fresh: Chat = try await bridge.call("chat.get", ["id": .string(id)])
            if studio.chat?.id == id { studio.chat = fresh }
        }
    }
}

/// What an answer with tools is doing, and what it asks for.
private struct AnswerRun: View {
    @Environment(Studio.self) private var studio
    var id: String
    var live: Bool
    @State private var open = false
    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let run = studio.sideRuns[id] {
                let steps = run.lanes.flatMap(\.steps).filter { $0.kind != "say" && $0.kind != "think" }
                if !steps.isEmpty {
                    DisclosureGroup(isExpanded: Binding(get: { open || live }, set: { open = $0 })) {
                        VStack(alignment: .leading, spacing: 12) { ForEach(steps) { StepRow(step: $0) } }.padding(.top, 8)
                    } label: { Text(steps.count == 1 ? "1 step" : "\(steps.count) steps").font(.callout).foregroundStyle(Theme.quiet) }
                }
                ForEach(run.approvals.filter { $0.state == "open" }) { approval in
                    ApprovalCard(approval: approval, run: run.id).clipShape(RoundedRectangle(cornerRadius: Theme.radius, style: .continuous))
                }
            }
        }
        .onAppear { studio.loadSideRun(id) }
    }
}

struct ArtifactChip: View {
    @Environment(Studio.self) private var studio
    var id: String
    var body: some View {
        if let artifact = studio.artifacts.first(where: { $0.id == id }) {
            HStack(spacing: 10) {
                Image(systemName: "testtube.2").foregroundStyle(Theme.accent)
                VStack(alignment: .leading) {
                    Text(artifact.title).fontWeight(.medium).lineLimit(1)
                    Text(artifact.currentReport?.headline ?? "Not tested yet").font(.caption).foregroundStyle(Theme.quiet)
                }
                Spacer()
                if studio.testing.contains(id) { ProgressView().controlSize(.small) }
                else if artifact.currentReport == nil { Button("Test") { studio.test(artifact) } }
                Button("Open in Lab") { studio.openArtifact(id) }
            }.card(padding: 10).frame(maxWidth: 520)
        }
    }
}

private struct ChatComposer: View {
    @Environment(Studio.self) private var studio
    @Environment(Drafts.self) private var drafts
    @State private var picking = false
    @State private var sending = false
    @State private var saving: Task<Void, Never>?
    @State private var model: String?

    private var streaming: Bool { studio.chat?.messages.last?.status == "streaming" }

    var body: some View {
        @Bindable var drafts = drafts
        VStack(alignment: .leading, spacing: 8) {
            if !drafts.files.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) { HStack { ForEach(drafts.files) { file in Button { drafts.files.removeAll { $0.id == file.id } } label: { Label(file.name, systemImage: "xmark.circle.fill") }.buttonStyle(.bordered).controlSize(.small).help("Remove") } } }
            }
            PromptBox(text: $drafts.message, placeholder: "Message", minHeight: 60, maxHeight: 220)
            HStack(spacing: 12) {
                Button("Attach", systemImage: "paperclip") { picking = true }.quietIcon("Attach files")
                ModelMenu(selection: Binding(get: { studio.chat?.model ?? model }, set: { choose($0) })).labelsHidden().fixedSize()
                BoostMenu(boost: Binding(get: { options.boost }, set: { value in change { $0.boost = value } }))
                ToolMenu(
                    tools: Binding(get: { Set(options.tools ?? []) }, set: { value in change { $0.tools = value.sorted() } }),
                    folder: Binding(get: { options.folder }, set: { value in change { $0.folder = value } })
                )
                Spacer()
                if streaming {
                    Button("Stop", systemImage: "stop.fill") { if let id = studio.chat?.id { studio.act { try await $0.run("chat.stop", ["id": .string(id)]) } } }.keyboardShortcut(".", modifiers: .command)
                } else {
                    Button { send() } label: { Label("Send", systemImage: "arrow.up") }.primaryAction()
                        .keyboardShortcut(.return, modifiers: .command).disabled(sending || (drafts.message.isEmpty && drafts.files.isEmpty)).help("Send (⌘Return)")
                }
            }
        }
        .padding(.horizontal, 28).padding(.vertical, 14).frame(maxWidth: 860).frame(maxWidth: .infinity)
        .fileImporter(isPresented: $picking, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            if case .success(let urls) = result { urls.forEach(add) }
        }
        .dropDestination(for: URL.self) { urls, _ in urls.forEach(add); return !urls.isEmpty }
    }

    private var options: ChatOptions {
        studio.chat?.options ?? studio.nextOptions ?? ChatOptions(webSearch: studio.settings.webSearchDefault, boost: studio.settings.boost)
    }
    /// A folder and its tools change together, so each change starts from the newest options.
    private func change(_ edit: (inout ChatOptions) -> Void) {
        var changed = options
        edit(&changed)
        if studio.chat == nil { studio.nextOptions = changed; return }
        studio.chat?.options = changed
        // A folder brings its tools, as two changes. They are saved as one.
        let id = studio.chat?.id
        saving?.cancel()
        saving = Task {
            try? await Task.sleep(nanoseconds: 60_000_000)
            if !Task.isCancelled, studio.chat?.id == id { studio.updateChat(["options": changed.json]) }
        }
    }
    private func choose(_ id: String?) {
        model = id
        if studio.chat != nil { studio.updateChat(["model": .optional(id)]) }
    }
    private func add(_ url: URL) {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size <= 20_000_000, let data = try? Data(contentsOf: url) else { return studio.say("Files can be up to 20 MB.", isError: true) }
        drafts.files.append(OutgoingFile(name: url.lastPathComponent, mime: UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream", data: data))
    }
    private func send() {
        let message = drafts.message, attached = drafts.files
        sending = true
        drafts.message = ""
        drafts.files = []
        Task {
            if studio.chat == nil, let model, let bridge = studio.bridge {
                var arguments: [String: JSONValue] = ["model": .string(model)]
                if let options = studio.nextOptions { arguments["options"] = options.json }
                studio.chat = try? await bridge.call("chat.create", .object(arguments))
            }
            if await !studio.send(message, attachments: attached) { drafts.message = message; drafts.files = attached }
            sending = false
        }
    }
}
