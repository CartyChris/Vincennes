import SwiftUI
import UniformTypeIdentifiers

/// Methods that a boost adds when they fit.
struct SkillsView: View {
    @Environment(Studio.self) private var studio
    @State private var selected: String?
    @State private var title = ""
    @State private var about = ""
    @State private var text = ""
    @State private var importing = false
    @State private var doomed: Skill?

    private var current: Skill? { studio.skills.first { $0.id == selected } }

    var body: some View {
        HSplitView {
            List(selection: $selected) {
                rows("Yours", studio.skills.filter { !$0.builtin })
                rows("Built in", studio.skills.filter(\.builtin))
            }.listStyle(.inset).tint(Theme.prominent).frame(minWidth: 190, idealWidth: 240, maxWidth: 260)
            VStack(alignment: .leading, spacing: 14) {
                TextField("Name", text: $title).font(.title2.weight(.semibold)).textFieldStyle(.plain)
                TextField("When it helps. A boost picks skills by these words.", text: $about, axis: .vertical).lineLimit(1...3).textFieldStyle(.roundedBorder)
                PromptBox(text: $text, placeholder: "How this kind of work is done well", minHeight: 200, maxHeight: .infinity, fills: true)
                HStack {
                    Button("New skill") { selected = nil; title = ""; about = ""; text = "" }
                    Button("Import SKILL.md…") { importing = true }
                    if let current, !current.builtin { Button("Delete", role: .destructive) { doomed = current } }
                    Spacer()
                    Button(current?.builtin == true ? "Save a copy" : "Save") { save() }.primaryAction().keyboardShortcut("s").help("Save (⌘S)").disabled(title.isEmpty || text.isEmpty)
                }
            }.padding(20).frame(minWidth: 440, maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        }
        .onAppear { if selected == nil, title.isEmpty, text.isEmpty { selected = studio.skills.first?.id } }
        .onChange(of: selected) { if let current { title = current.title; about = current.about; text = current.body } }
        .confirmDelete($doomed, name: { $0.title }) { delete($0) }
        .fileImporter(isPresented: $importing, allowedContentTypes: [.plainText, UTType(filenameExtension: "md") ?? .plainText], allowsMultipleSelection: true) { result in
            if case .success(let urls) = result { urls.forEach(take) }
        }
    }

    @ViewBuilder private func rows(_ name: String, _ list: [Skill]) -> some View {
        if !list.isEmpty { Section(name) { ForEach(list) { Text($0.title).lineLimit(1).padding(.vertical, 2).listRowSeparator(.hidden).tag($0.id) } } }
    }

    private func save(_ arguments: [String: JSONValue]) {
        studio.act { bridge in
            let saved: Skill = try await bridge.call("skill.save", .object(arguments))
            studio.skills = try await bridge.call("skill.list")
            selected = saved.id
        }
    }
    private func save() {
        var arguments: [String: JSONValue] = ["title": .string(title), "about": .string(about), "body": .string(text)]
        if let current, !current.builtin { arguments["id"] = .string(current.id) }
        save(arguments)
    }
    private func take(_ url: URL) {
        guard let body = TextFile.read(url) else { return studio.say("\(url.lastPathComponent) isn't a text file.", isError: true) }
        // A SKILL.md brings its own name. Other files are named after themselves or their folder.
        let name = url.deletingPathExtension().lastPathComponent
        let fallback = name.uppercased() == "SKILL" ? url.deletingLastPathComponent().lastPathComponent : name
        save(["title": body.hasPrefix("---") ? "" : .string(fallback), "body": .string(body)])
    }
    private func delete(_ skill: Skill) {
        studio.act { bridge in
            try await bridge.run("skill.delete", ["id": .string(skill.id)])
            studio.skills = try await bridge.call("skill.list")
            selected = nil; title = ""; about = ""; text = ""
        }
    }
}

enum TextFile {
    static func read(_ url: URL, limit: Int = 2 * 1024 * 1024) -> String? {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size <= limit else { return nil }
        return try? String(contentsOf: url, encoding: .utf8)
    }
}

/// Facts that boosts may use. Models can suggest one, and only the person saves it.
struct MemoryView: View {
    @Environment(Studio.self) private var studio
    @State private var fresh = ""
    @State private var editing: Memory?
    @State private var words = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text("Short facts about you and your work. A boost adds the ones that fit a request. They stay on this Mac until a request that uses them goes to a model.").font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
                HStack {
                    TextField("Something to remember", text: $fresh, axis: .vertical).lineLimit(1...4).textFieldStyle(.roundedBorder).onSubmit(add)
                    Button("Remember") { add() }.primaryAction().disabled(fresh.isEmpty)
                }
                if studio.memories.isEmpty {
                    EmptyState(symbol: "brain", title: "Nothing remembered yet", text: "For example: “I write Swift for macOS 14 and later” or “Prices in my shop include tax.”") {}
                }
                ForEach(studio.memories) { memory in
                    HStack(alignment: .top, spacing: 12) {
                        if editing?.id == memory.id {
                            TextField("", text: $words, axis: .vertical).lineLimit(1...6).textFieldStyle(.roundedBorder)
                            Button("Save") { studio.remember(words, always: memory.always, id: memory.id); editing = nil }.disabled(words.isEmpty)
                            Button("Cancel") { editing = nil }
                        } else {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(memory.text).textSelection(.enabled)
                                if memory.source != "person" { Text("Suggested by a model and allowed by you").font(.caption).foregroundStyle(Theme.quiet) }
                            }.frame(maxWidth: .infinity, alignment: .leading)
                            Toggle("Always", isOn: Binding(get: { memory.always }, set: { studio.remember(memory.text, always: $0, id: memory.id) })).toggleStyle(.checkbox).help("Add this to every boosted request")
                            Button("Edit", systemImage: "pencil") { editing = memory; words = memory.text }.quietIcon("Change it")
                            Button("Forget", systemImage: "trash") { studio.forget(memory) }.quietIcon("Forget it")
                        }
                    }.card(padding: 12)
                }
            }.padding(24).frame(maxWidth: 760, alignment: .leading).frame(maxWidth: .infinity)
        }
    }
    private func add() {
        guard !fresh.isEmpty else { return }
        studio.remember(fresh)
        fresh = ""
    }
}

/// The person's own documents, searched on this Mac.
struct DocumentsView: View {
    @Environment(Studio.self) private var studio
    @State private var name = ""
    @State private var target: Shelf?
    @State private var importing = false
    @State private var doomed: Shelf?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text("Notes, manuals, code or data that answers should rest on. A boost finds the passages that fit a request and adds only those. The search runs on this Mac.").font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
                HStack {
                    TextField("Name for a new set", text: $name).textFieldStyle(.roundedBorder)
                    Button("Add files…") { target = nil; importing = true }.primaryAction().disabled(name.isEmpty)
                }
                if studio.shelves.isEmpty {
                    EmptyState(symbol: "books.vertical", title: "No documents yet", text: "Text, Markdown, code, CSV and HTML files work, up to 4 MB in one set.") {}
                }
                ForEach(studio.shelves) { shelf in
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Text(shelf.title).font(.headline)
                            Text(shelf.files.count == 1 ? "1 file" : "\(shelf.files.count) files").foregroundStyle(Theme.quiet)
                            Spacer()
                            Button("Add files…") { target = shelf; importing = true }.controlSize(.small)
                            Button("Delete", systemImage: "trash") { doomed = shelf }.quietIcon("Delete this set")
                        }
                        ForEach(shelf.files, id: \.self) { file in
                            HStack {
                                Label(file.path, systemImage: "doc.text").lineLimit(1)
                                Spacer()
                                Text(Format.bytes(file.bytes)).foregroundStyle(Theme.quiet)
                                Button("Remove", systemImage: "xmark") { remove(file, from: shelf) }.quietIcon("Remove this file")
                            }.font(.callout)
                        }
                    }.card(padding: 14)
                }
            }.padding(24).frame(maxWidth: 760, alignment: .leading).frame(maxWidth: .infinity)
        }
        .confirmDelete($doomed, name: { $0.title }) { shelf in
            studio.act { bridge in
                try await bridge.run("shelf.delete", ["id": .string(shelf.id)])
                studio.shelves = try await bridge.call("shelf.list")
            }
        }
        .fileImporter(isPresented: $importing, allowedContentTypes: [.text, .sourceCode, .json, .commaSeparatedText, .html, .xml, .data], allowsMultipleSelection: true) { result in
            if case .success(let urls) = result { add(urls) }
        }
    }

    private func add(_ urls: [URL]) {
        var files: [String: JSONValue] = [:]
        var refused: [String] = []
        for url in urls {
            if let text = TextFile.read(url, limit: 4 * 1024 * 1024) { files[url.lastPathComponent] = .string(text) } else { refused.append(url.lastPathComponent) }
        }
        if !refused.isEmpty { studio.say("Left out \(refused.joined(separator: ", ")).", hint: "Only text files up to 4 MB can be searched.", isError: true) }
        guard !files.isEmpty else { return }
        var arguments: [String: JSONValue] = ["title": .string(target?.title ?? name), "files": .object(files)]
        if let target { arguments["id"] = .string(target.id) }
        studio.act { bridge in
            let _: Shelf = try await bridge.call("shelf.save", .object(arguments))
            studio.shelves = try await bridge.call("shelf.list")
            name = ""
        }
    }
    private func remove(_ file: ShelfFile, from shelf: Shelf) {
        studio.act { bridge in
            let _: Shelf = try await bridge.call("shelf.remove_file", ["id": .string(shelf.id), "path": .string(file.path)])
            studio.shelves = try await bridge.call("shelf.list")
        }
    }
}
