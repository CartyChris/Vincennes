import SwiftUI
import UniformTypeIdentifiers

struct ChatsView: View {
    @Environment(Studio.self) private var studio
    @State private var query = ""
    var body: some View {
        HSplitView {
            VStack(spacing: 0) {
                HStack {
                    TextField("Search", text: $query).textFieldStyle(.roundedBorder)
                    Button("New chat", systemImage: "square.and.pencil") { studio.chat = nil }.labelStyle(.iconOnly).buttonStyle(.borderless)
                }.padding(10)
                List(selection: Binding(get: { studio.chat?.id }, set: { if let id = $0 { studio.openChat(id) } })) {
                    ForEach(studio.chats.filter { query.isEmpty || $0.title.localizedCaseInsensitiveContains(query) || $0.preview.localizedCaseInsensitiveContains(query) }) { chat in
                        VStack(alignment: .leading, spacing: 2) {
                            HStack {
                                Text(chat.title).lineLimit(1)
                                Spacer()
                                if chat.pinned { Image(systemName: "pin.fill").imageScale(.small).foregroundStyle(.secondary) }
                                Text(Format.when(chat.updatedAt)).font(.caption).foregroundStyle(.secondary)
                            }
                            Text(chat.preview.isEmpty ? "Empty" : chat.preview).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                        .tag(chat.id)
                        .contextMenu {
                            Button(chat.pinned ? "Unpin" : "Pin") { pin(chat) }
                            Button("Delete", role: .destructive) { studio.deleteChat(chat.id) }
                        }
                    }
                }.listStyle(.sidebar)
            }.frame(minWidth: 210, idealWidth: 250, maxWidth: 360)
            ChatDetail().frame(minWidth: 480, maxWidth: .infinity, maxHeight: .infinity)
        }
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
                }
            } else {
                EmptyState(symbol: "bubble.left.and.bubble.right", title: "Chat through Venice's API",
                           text: studio.hasKey ? "Pick any Venice model, attach files, and send code straight to the Lab." : "Add your Venice API key to chat here. The Venice tab works without one.") {
                    if !studio.hasKey { Button("Add API key") { studio.settingsOpen = true }.keyboardShortcut(.defaultAction) }
                }
            }
            ChatComposer()
        }
    }

    private func header(_ chat: Chat) -> some View {
        HStack {
            Text(chat.title).font(.title3.weight(.semibold)).lineLimit(1)
            Spacer()
            Label("API", systemImage: "bolt.horizontal").font(.caption).foregroundStyle(.secondary).help("This chat uses your API key. It doesn't appear on Venice's site.")
            Button("Chat settings", systemImage: "slider.horizontal.3") { optionsOpen.toggle() }.labelStyle(.iconOnly)
                .popover(isPresented: $optionsOpen, arrowEdge: .bottom) { ChatSettings(chat: chat).frame(width: 340) }
            Button("Export", systemImage: "square.and.arrow.up") { export(chat) }.labelStyle(.iconOnly)
        }.buttonStyle(.borderless).padding(.horizontal, 16).padding(.vertical, 10)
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

    var body: some View {
        if message.role == "user" {
            VStack(alignment: .trailing, spacing: 6) {
                if !message.attachments.isEmpty {
                    HStack { ForEach(message.attachments, id: \.self) { file in Label("\(file.name), \(Format.bytes(file.bytes))", systemImage: "paperclip").font(.caption).padding(6).background(.quaternary, in: Capsule()) } }
                }
                Text(message.text).textSelection(.enabled).padding(.horizontal, 14).padding(.vertical, 10)
                    .background(Theme.accent.opacity(0.15), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }.frame(maxWidth: .infinity, alignment: .trailing).padding(.leading, 80)
        } else {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 8) {
                    Text(studio.modelName(message.model)).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                    if message.status == "streaming" { ProgressView().controlSize(.mini) }
                }
                if !message.reasoning.isEmpty {
                    DisclosureGroup(isExpanded: $showThinking) {
                        Text(message.reasoning).font(.callout).foregroundStyle(.secondary).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
                    } label: { Text("Thinking").font(.callout).foregroundStyle(.secondary) }
                }
                if !message.text.isEmpty {
                    MarkdownText(text: message.text) { language, code in
                        studio.labFromText("```\(language)\n\(code)\n```", source: ["type": "chat", "message": .string(message.id)], inPanel: false)
                    }
                }
                if let error = message.error {
                    Label { VStack(alignment: .leading) { Text(error.message); if let hint = error.hint { Text(hint).foregroundStyle(.secondary) } } } icon: { Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.warn) }.card(padding: 10)
                }
                ForEach(message.artifacts, id: \.self) { id in ArtifactChip(id: id) }
                if !message.citations.isEmpty { sources }
                if message.status != "streaming" { footer }
            }.frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var sources: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("Sources").font(.caption.weight(.semibold)).foregroundStyle(.secondary)
            ForEach(message.citations, id: \.self) { source in
                if let url = URL(string: source.url), url.scheme == "https" { Link(source.title.isEmpty ? (url.host() ?? source.url) : source.title, destination: url).font(.callout).help(source.url) }
            }
        }
    }

    private var footer: some View {
        HStack(spacing: 14) {
            Button("Copy", systemImage: "doc.on.doc") { NSPasteboard.general.clearContents(); NSPasteboard.general.setString(message.text, forType: .string) }
            Button("Branch from here", systemImage: "arrow.triangle.branch") { branch() }
            if isLast { Button("Try again", systemImage: "arrow.clockwise") { retry() } }
            if message.status == "stopped" { Text("Stopped").foregroundStyle(.secondary) }
            Spacer()
            if let cost = message.costUsd { Text(Format.usd(cost)).foregroundStyle(.secondary) }
        }.labelStyle(.iconOnly).buttonStyle(.borderless).font(.caption)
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

struct ArtifactChip: View {
    @Environment(Studio.self) private var studio
    var id: String
    var body: some View {
        if let artifact = studio.artifacts.first(where: { $0.id == id }) {
            HStack(spacing: 10) {
                Image(systemName: "testtube.2").foregroundStyle(Theme.accent)
                VStack(alignment: .leading) {
                    Text(artifact.title).fontWeight(.medium).lineLimit(1)
                    Text(artifact.currentReport?.headline ?? "Not tested yet").font(.caption).foregroundStyle(.secondary)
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
    @State private var text = ""
    @State private var files: [OutgoingFile] = []
    @State private var picking = false
    @State private var sending = false
    @State private var model: String?

    private var streaming: Bool { studio.chat?.messages.last?.status == "streaming" }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !files.isEmpty {
                HStack { ForEach(files) { file in Button { files.removeAll { $0.id == file.id } } label: { Label(file.name, systemImage: "xmark.circle.fill") }.buttonStyle(.bordered).controlSize(.small).help("Remove") } }
            }
            PromptBox(text: $text, placeholder: "Message", minHeight: 64, maxHeight: 220)
            HStack(spacing: 12) {
                Button("Attach", systemImage: "paperclip") { picking = true }.labelStyle(.iconOnly)
                ModelMenu(selection: Binding(get: { studio.chat?.model ?? model }, set: { choose($0) })).labelsHidden().frame(maxWidth: 260)
                Spacer()
                if streaming {
                    Button("Stop", systemImage: "stop.fill") { if let id = studio.chat?.id { studio.act { try await $0.run("chat.stop", ["id": .string(id)]) } } }.keyboardShortcut(".", modifiers: .command)
                } else {
                    Button { send() } label: { Label("Send", systemImage: "arrow.up") }.buttonStyle(.borderedProminent)
                        .keyboardShortcut(.return, modifiers: .command).disabled(sending || (text.isEmpty && files.isEmpty)).help("Send (⌘Return)")
                }
            }
        }
        .padding(14).frame(maxWidth: 860).frame(maxWidth: .infinity)
        .fileImporter(isPresented: $picking, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            if case .success(let urls) = result { urls.forEach(add) }
        }
        .dropDestination(for: URL.self) { urls, _ in urls.forEach(add); return !urls.isEmpty }
    }

    private func choose(_ id: String?) {
        model = id
        if studio.chat != nil { studio.updateChat(["model": .optional(id)]) }
    }
    private func add(_ url: URL) {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size <= 20_000_000, let data = try? Data(contentsOf: url) else { return studio.say("Files can be up to 20 MB.", isError: true) }
        files.append(OutgoingFile(name: url.lastPathComponent, mime: UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream", data: data))
    }
    private func send() {
        let message = text, attached = files
        sending = true
        text = ""
        files = []
        Task {
            if studio.chat == nil, let model, let bridge = studio.bridge { studio.chat = try? await bridge.call("chat.create", ["model": .string(model)]) }
            if await !studio.send(message, attachments: attached) { text = message; files = attached }
            sending = false
        }
    }
}
