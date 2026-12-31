import SwiftUI

struct PromptsView: View {
    @Environment(Studio.self) private var studio
    @State private var selected: String?
    @State private var title = ""
    @State private var text = ""
    @State private var people: [Persona] = []
    @State private var personQuery = ""
    @State private var doomed: Prompt?

    var body: some View {
        @Bindable var studio = studio
        VStack(spacing: 0) {
            Picker("Show", selection: $studio.librarySection) { 
                Text("Prompts").tag("prompts"); Text("Skills").tag("skills"); Text("Memory").tag("memory"); Text("Documents").tag("documents"); Text("Venice characters").tag("characters")
            }.segments().frame(width: 560).frame(height: 44)
            Divider()
            switch studio.librarySection {
            case "skills": SkillsView()
            case "memory": MemoryView()
            case "documents": DocumentsView()
            case "characters": characters
            default: prompts
            }
        }
    }

    private var prompts: some View {
        HSplitView {
            List(selection: $selected) {
                rows("Yours", studio.prompts.filter { !$0.builtin })
                rows("Built in", studio.prompts.filter(\.builtin))
            }.listStyle(.inset).tint(Theme.prominent).frame(minWidth: 190, idealWidth: 240, maxWidth: 260)
            VStack(alignment: .leading, spacing: 14) {
                TextField("Title", text: $title).font(.title2.weight(.semibold)).textFieldStyle(.plain)
                PromptBox(text: $text, placeholder: "Write the prompt. Use {{name}} for a blank to fill in.", minHeight: 200, maxHeight: .infinity, fills: true)
                HStack {
                    Button("New prompt") { selected = nil; title = ""; text = "" }
                    if let current, !current.builtin { Button("Delete", role: .destructive) { doomed = current } }
                    Spacer()
                    Button("Use on Venice") { studio.draft = text; studio.panelTab = .compose; studio.panelOpen = true; studio.section = .site }.disabled(text.isEmpty)
                    Button(current?.builtin == true ? "Save a copy" : "Save") { save() }.primaryAction().help("Save (⌘S)").keyboardShortcut("s").disabled(title.isEmpty || text.isEmpty)
                }
            }.padding(20).frame(minWidth: 440, maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        }
        .onAppear {
            if let kept = studio.unsavedPrompt {
                if kept.id == nil { title = kept.title; text = kept.text; studio.unsavedPrompt = nil } else { selected = kept.id }
            } else if selected == nil, title.isEmpty, text.isEmpty { selected = studio.prompts.first?.id }
        }
        .onDisappear {
            let changed = title != (current?.title ?? "") || text != (current?.body ?? "")
            studio.unsavedPrompt = changed ? UnsavedPrompt(id: selected, title: title, text: text) : nil
        }
        .confirmDelete($doomed, name: { $0.title }) { delete($0) }
        .onChange(of: selected) {
            if let kept = studio.unsavedPrompt, kept.id == selected { title = kept.title; text = kept.text; studio.unsavedPrompt = nil }
            else if let current { title = current.title; text = current.body }
        }
    }

    @ViewBuilder private func rows(_ name: String, _ list: [Prompt]) -> some View {
        if !list.isEmpty {
            Section(name) { ForEach(list) { Text($0.title).lineLimit(1).padding(.vertical, 2).listRowSeparator(.hidden).tag($0.id) } }
        }
    }

    private var characters: some View {
        VStack {
            HStack {
                TextField("Search Venice's public characters", text: $personQuery).textFieldStyle(.roundedBorder).onSubmit { search() }
                Button("Search") { search() }.disabled(!studio.hasKey)
            }.frame(maxWidth: 520).padding(16)
            if people.isEmpty {
                EmptyState(symbol: "theatermasks", title: "Chat with a character", text: studio.hasKey ? "Search to find one, then start an API chat with it." : "This needs your Venice API key. On Venice's own site, characters work without one.") {
                    if studio.hasKey { Button("Show popular ones") { search() } } else { Button("Add API key") { studio.settingsOpen = true }.primaryAction() }
                }
            } else {
                ScrollView {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 240), spacing: 12)], spacing: 12) {
                        ForEach(people) { person in
                            VStack(alignment: .leading, spacing: 8) {
                                Text(person.name).font(.headline).lineLimit(1)
                                Text(person.description).font(.callout).foregroundStyle(Theme.quiet).lineLimit(4)
                                Spacer(minLength: 0)
                                Button("Start a chat") { studio.newChat(persona: person) }
                            }.frame(maxWidth: .infinity, minHeight: 130, alignment: .topLeading).card()
                        }
                    }.padding(16)
                }
            }
        }
    }

    private var current: Prompt? { studio.prompts.first { $0.id == selected } }
    private func search() { studio.act { people = try await $0.callAsync("characters.search", ["query": .string(personQuery), "limit": 40]) } }
    private func save() {
        studio.act { bridge in
            var arguments: [String: JSONValue] = ["title": .string(title), "body": .string(text)]
            if let current, !current.builtin { arguments["id"] = .string(current.id) }
            let saved: Prompt = try await bridge.call("prompt.save", .object(arguments))
            studio.prompts = try await bridge.call("prompt.list")
            selected = saved.id
        }
    }
    private func delete(_ prompt: Prompt) {
        studio.act { bridge in
            try await bridge.run("prompt.delete", ["id": .string(prompt.id)])
            studio.prompts = try await bridge.call("prompt.list")
            selected = nil; title = ""; text = ""
        }
    }
}
