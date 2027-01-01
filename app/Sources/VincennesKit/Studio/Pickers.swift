import SwiftUI

/// The tools a model can be given, in words.
enum ToolList {
    struct Item: Identifiable { var id: String; var title: String; var symbol: String }
    static let mind = [
        Item(id: "calculate", title: "Work out sums exactly", symbol: "function"),
        Item(id: "recall", title: "Look in memory", symbol: "brain"),
        Item(id: "remember", title: "Suggest things to remember", symbol: "bookmark"),
        Item(id: "look_up", title: "Search my documents", symbol: "books.vertical"),
        Item(id: "ask_model", title: "Ask another model", symbol: "bubble.left.and.bubble.right"),
    ]
    static let web = [
        Item(id: "web_search", title: "Search the web", symbol: "magnifyingglass"),
        Item(id: "read_page", title: "Read web pages", symbol: "doc.richtext"),
        Item(id: "make_image", title: "Make images", symbol: "photo"),
    ]
    static let workspace = [
        Item(id: "write_file", title: "Write files for the Lab", symbol: "doc.badge.plus"),
        Item(id: "read_file", title: "Read those files", symbol: "doc"),
        Item(id: "list_files", title: "List those files", symbol: "list.bullet"),
        Item(id: "test_artifact", title: "Test in the Lab", symbol: "testtube.2"),
    ]
    static let folder = [
        Item(id: "list_disk", title: "List files", symbol: "folder"),
        Item(id: "read_disk", title: "Read files", symbol: "doc.text"),
        Item(id: "find_disk", title: "Search in files", symbol: "doc.text.magnifyingglass"),
        Item(id: "write_disk", title: "Write files (asks first)", symbol: "square.and.pencil"),
        Item(id: "edit_disk", title: "Change files (asks first)", symbol: "pencil.line"),
        Item(id: "run_command", title: "Run commands (asks first)", symbol: "terminal"),
    ]
    static let own = Item(id: "mcp_tools", title: "My MCP tools (asks first)", symbol: "puzzlepiece.extension")

    static let onDisk = Set(folder.map(\.id))
    static let names: [String: String] = Dictionary(uniqueKeysWithValues: (mind + web + workspace + folder + [own]).map { ($0.id, $0.title) })
}

/// Chooses tools, and a folder for those that work with files.
struct ToolMenu: View {
    @Environment(Studio.self) private var studio
    @Binding var tools: Set<String>
    @Binding var folder: String?
    /// The site has no workspace of its own, because a person carries each message.
    var workspace = true

    private var count: Int { tools.filter { folder != nil || !ToolList.onDisk.contains($0) }.count }

    var body: some View {
        HStack(spacing: 8) {
            Menu(count == 0 ? "No tools" : count == 1 ? "1 tool" : "\(count) tools", systemImage: "wrench.and.screwdriver") {
                Section("Thinking") { toggles(ToolList.mind) }
                Section("The web, through Venice's API") { toggles(ToolList.web) }
                if workspace { Section("Pages and apps") { toggles(ToolList.workspace) } }
                if studio.engines.helper.running {
                    Section(folder == nil ? "A folder on this Mac: choose one first" : "In your folder") { toggles(ToolList.folder).disabled(folder == nil) }
                    Section("Your own") { toggles([ToolList.own]) }
                }
                Divider()
                Button("Turn all off") { tools = [] }
            }.fixedSize().help("What the model may use")
            if studio.engines.helper.running {
                if let folder {
                    Button { self.folder = nil; tools.subtract(ToolList.onDisk) } label: {
                        Label((folder as NSString).lastPathComponent, systemImage: "xmark.circle.fill")
                    }.buttonStyle(.bordered).controlSize(.small).lineLimit(1).help("Stop using \(folder)")
                } else {
                    Button("Choose a folder", systemImage: "folder") { choose() }.quietIcon("Let the model work in a folder")
                }
            }
        }
    }

    @ViewBuilder private func toggles(_ items: [ToolList.Item]) -> some View {
        ForEach(items) { item in
            Toggle(isOn: Binding(get: { tools.contains(item.id) }, set: { if $0 { tools.insert(item.id) } else { tools.remove(item.id) } })) { Label(item.title, systemImage: item.symbol) }
        }
    }

    private func choose() {
        guard let path = studio.chooseFolder() else { return }
        folder = path
        tools.formUnion(ToolList.onDisk)
    }
}

/// Turns a boost on and chooses its parts.
struct BoostMenu: View {
    @Environment(Studio.self) private var studio
    @Binding var boost: Boost

    var body: some View {
        Menu {
            Toggle("Boost", isOn: $boost.on)
            Divider()
            Group {
                Toggle("How to answer well", isOn: $boost.standards)
                Toggle("Choose skills for me", isOn: $boost.autoSkills)
                Toggle("What Vincennes remembers", isOn: $boost.memory)
                Toggle("My documents", isOn: $boost.knowledge)
                Menu("Always use these skills") {
                    ForEach(studio.skills) { skill in
                        Toggle(skill.title, isOn: Binding(
                            get: { boost.skills.contains(skill.id) },
                            set: { if $0 { boost.skills.append(skill.id) } else { boost.skills.removeAll { $0 == skill.id } } }
                        ))
                    }
                }
            }.disabled(!boost.on)
            Divider()
            Button("Skills, memory and documents…") { studio.librarySection = "skills"; studio.section = .library }
        } label: {
            Label(boost.on ? "Boost on" : "Boost off", systemImage: boost.on ? "bolt.fill" : "bolt.slash")
        }
        .fixedSize()
        .help("Adds standards, fitting skills, memory and your documents to the prompt")
    }
}

/// What a boost added, in one quiet line.
struct UsedLine: View {
    var used: [Used]
    private var text: String {
        func names(_ kind: String) -> [String] { used.filter { $0.kind == kind }.map(\.title) }
        var parts = names("skill")
        let known = names("memory").count
        if known > 0 { parts.append(known == 1 ? "1 memory" : "\(known) memories") }
        parts += names("knowledge")
        return parts.joined(separator: ", ")
    }
    var body: some View {
        if !used.isEmpty {
            Label(text, systemImage: "bolt.fill").font(.caption).foregroundStyle(Theme.quiet).lineLimit(2)
                .help(used.map(\.title).joined(separator: "\n")).accessibilityLabel("Boosted with \(text)")
        }
    }
}

/// What a check found, and what can be done about it.
struct CheckResult: View {
    var check: AnswerCheck
    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let score = check.score { Text("\(score) of 100\(check.modelName.map { ", says \($0)" } ?? "")").font(.headline) }
            ForEach(check.findings, id: \.self) { item in row(item.title, symbol: "xmark.circle.fill", color: Theme.bad) }
            ForEach(check.problems ?? [], id: \.self) { item in row(item.what, detail: item.fix, symbol: "exclamationmark.circle.fill", color: Theme.warn) }
            if check.findings.isEmpty, (check.problems ?? []).isEmpty {
                row(check.score == nil ? "Nothing is cut off, left out or added up wrong. That doesn't say it is true." : "No problems found.", symbol: "checkmark.circle.fill", color: Theme.good)
            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }
    private func row(_ text: String, detail: String = "", symbol: String, color: Color) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: symbol).foregroundStyle(color).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(text).textSelection(.enabled)
                if !detail.isEmpty { Text(detail).foregroundStyle(Theme.quiet).textSelection(.enabled) }
            }
        }.font(.callout).fixedSize(horizontal: false, vertical: true)
    }
}
