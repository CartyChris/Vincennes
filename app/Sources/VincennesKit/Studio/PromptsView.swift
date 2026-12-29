import SwiftUI

struct PromptsView: View {
    @Environment(Studio.self) private var studio
    @State private var selected: String?
    @State private var title = ""
    @State private var text = ""
    @State private var people: [Persona] = []
    @State private var personQuery = ""
    @State private var showing = "prompts"

    var body: some View {
        VStack(spacing: 0) {
            Picker("Show", selection: $showing) { Text("Prompts").tag("prompts"); Text("Venice characters").tag("characters") }
                .pickerStyle(.segmented).labelsHidden().frame(width: 300).padding(10)
            Divider()
            if showing == "prompts" { prompts } else { characters }
        }
    }

    private var prompts: some View {
        HSplitView {
            List(selection: $selected) {
                ForEach(studio.prompts) { prompt in
                    VStack(alignment: .leading) {
                        Text(prompt.title)
                        Text(prompt.builtin ? "Built in" : "Yours").font(.caption).foregroundStyle(.secondary)
                    }.tag(prompt.id)
                }
            }.frame(minWidth: 210, idealWidth: 260, maxWidth: 360)
            VStack(alignment: .leading, spacing: 14) {
                TextField("Title", text: $title).font(.title3).textFieldStyle(.plain)
                PromptBox(text: $text, placeholder: "Write the prompt. Use {{name}} for a blank to fill in.", minHeight: 260, maxHeight: .infinity)
                HStack {
                    Button("New prompt") { selected = nil; title = ""; text = "" }
                    if let current, !current.builtin { Button("Delete", role: .destructive) { delete(current) } }
                    Spacer()
                    Button("Use on Venice") { studio.draft = text; studio.panelTab = .compose; studio.panelOpen = true; studio.section = .site }.disabled(text.isEmpty)
                    Button(current?.builtin == true ? "Save a copy" : "Save") { save() }.buttonStyle(.borderedProminent).keyboardShortcut("s").disabled(title.isEmpty || text.isEmpty)
                }
            }.padding(20).frame(minWidth: 440, maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        }
        .onChange(of: selected) { if let current { title = current.title; text = current.body } }
    }

    private var characters: some View {
        VStack {
            HStack {
                TextField("Search Venice's public characters", text: $personQuery).textFieldStyle(.roundedBorder).onSubmit { search() }
                Button("Search") { search() }.disabled(!studio.hasKey)
            }.frame(maxWidth: 520).padding(16)
            if people.isEmpty {
                EmptyState(symbol: "theatermasks", title: "Chat with a character", text: studio.hasKey ? "Search to find one, then start an API chat with it." : "This needs your Venice API key. On Venice's own site, characters work without one.") {
                    if studio.hasKey { Button("Show popular ones") { search() } } else { Button("Add API key") { studio.settingsOpen = true } }
                }
            } else {
                ScrollView {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 240), spacing: 12)], spacing: 12) {
                        ForEach(people) { person in
                            VStack(alignment: .leading, spacing: 8) {
                                Text(person.name).font(.headline).lineLimit(1)
                                Text(person.description).font(.callout).foregroundStyle(.secondary).lineLimit(4)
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
