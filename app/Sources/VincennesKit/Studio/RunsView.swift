import SwiftUI

struct RunsView: View {
    @Environment(Studio.self) private var studio
    @State private var doomed: RunSummary?
    var body: some View {
        HSplitView {
            VStack(spacing: 0) {
                Button { studio.run = nil; studio.newRunOpen = true } label: { Label("New run", systemImage: "plus").frame(maxWidth: .infinity) }
                    .help("New run (⇧⌘N)").padding(.horizontal, 10).frame(height: 44)
                Divider()
                List(selection: Binding(get: { studio.newRunOpen ? nil : studio.run?.id }, set: { if let id = $0 { studio.openRun(id) } })) {
                    ForEach(studio.runs) { run in
                        HStack(spacing: 8) {
                            StatusDot(status: run.status)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(run.title).lineLimit(1)
                                Text("\(Self.names[run.type] ?? run.type), \(Format.when(run.updatedAt))").rowDetail()
                            }
                        }
                        .padding(.vertical, 3)
                        .listRowSeparator(.hidden)
                        .tag(run.id).contextMenu { Button("Delete", role: .destructive) { doomed = run } }
                    }
                }
                .listStyle(.inset).tint(Theme.prominent).twoLineRows()
                .overlay { if studio.runs.isEmpty { Text("No runs yet").foregroundStyle(Theme.quiet) } }
            }.frame(minWidth: 190, idealWidth: 240, maxWidth: 260)
            Group { if let run = studio.run, !studio.newRunOpen { RunDetail(run: run).id(run.id) } else { NewRun() } }.frame(minWidth: 520, maxWidth: .infinity, maxHeight: .infinity)
        }
        .confirmDelete($doomed, name: { $0.title }) { delete($0.id) }
    }
    private func delete(_ id: String) {
        studio.act { bridge in
            try await bridge.run("run.delete", ["id": .string(id)])
            if studio.run?.id == id { studio.run = nil }
            studio.runs = try await bridge.call("run.list")
        }
    }
    static let names = ["build": "Build and test", "arena": "Compare models", "crew": "Crew", "agent": "Agent",
                        "fuse": "Best of several", "refine": "Refine an answer", "proof": "Test the boost", "code": "Work in a folder", "tools": "Tools"]
}

private struct Member: Identifiable {
    let id = UUID()
    var name: String
    var role: String
    var model: String?
    var tools: Set<String> = []
}

private struct NewRun: View {
    @Environment(Studio.self) private var studio
    @State private var type = "build"
    @Environment(Drafts.self) private var drafts
    @State private var model: String?
    @State private var reviewer: String?
    @State private var judge: String?
    @State private var rounds = 4
    @State private var contenders: Set<String> = []
    @State private var tools: Set<String> = ["web_search", "read_page", "write_file", "read_file", "list_files", "test_artifact"]
    @State private var panel = false
    @State private var members = [
        Member(name: "Planner", role: "Break the goal into a short plan with a clear finish line."),
        Member(name: "Maker", role: "Do the work the plan describes, completely.", tools: ["write_file", "read_file", "list_files", "test_artifact"]),
        Member(name: "Critic", role: "Check the result against the goal, fix what is wrong and give the final answer.", tools: ["read_file", "list_files", "test_artifact"]),
    ]
    @State private var limit = 1.0
    @State private var steps = 24
    @State private var folder: String?
    @State private var worker: String?
    @State private var check = ""
    @State private var startFrom = ""
    @State private var boost = Boost()

    static let kinds: [(String, String, String, String)] = [
        ("build", "Build and test", "hammer", "Writes an app or page, tests it in the Lab and repairs it until it passes."),
        ("arena", "Compare models", "square.split.2x1", "Gives one prompt to several models at once. A judge can rank them blind."),
        ("crew", "Crew", "person.3", "Several agents with their own roles, one after another or side by side."),
        ("agent", "Agent", "sparkle.magnifyingglass", "One agent that searches, reads, writes files and tests its work."),
        ("fuse", "Best of several", "arrow.triangle.merge", "Several models answer from different angles. One writes a single answer from the best of them."),
        ("refine", "Refine an answer", "wand.and.stars", "Writes, checks, criticises and rewrites. The best version wins, not the last."),
        ("code", "Work in a folder", "terminal", "One of your command-line tools works on a project until your check passes."),
        ("proof", "Test the boost", "scalemass", "Answers the same prompts with and without a boost, and has a judge compare them blind."),
    ]

    private var goal: String { drafts.goal }

    var body: some View {
        @Bindable var drafts = drafts
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                Text("What should they work on?").font(.title.bold())
                LazyVGrid(columns: [GridItem(.flexible(), spacing: 12), GridItem(.flexible())], spacing: 12) {
                    ForEach(Self.kinds, id: \.0) { kind in
                        Button { type = kind.0 } label: {
                            VStack(alignment: .leading, spacing: 6) {
                                HStack(spacing: 6) {
                                    Image(systemName: kind.2).frame(width: 26, height: 18, alignment: .leading).accessibilityHidden(true)
                                    Text(kind.1)
                                }.font(.headline)
                                Text(kind.3).font(.callout).foregroundStyle(Theme.quiet).multilineTextAlignment(.leading).fixedSize(horizontal: false, vertical: true)
                                Spacer(minLength: 0)
                            }.frame(maxWidth: .infinity, minHeight: 56, alignment: .topLeading).card(padding: 12).contentShape(Rectangle())
                                .overlay(RoundedRectangle(cornerRadius: Theme.radius, style: .continuous).strokeBorder(type == kind.0 ? Theme.accent : .clear, lineWidth: 2))
                        }.buttonStyle(.plain).accessibilityAddTraits(type == kind.0 ? .isSelected : [])
                    }
                }
                PromptBox(text: $drafts.goal, placeholder: placeholder, minHeight: 96)
                details
            }.padding(.horizontal, 28).padding(.vertical, 22).frame(maxWidth: 860, alignment: .leading).frame(maxWidth: .infinity)
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { startBar }
        .onAppear { limit = studio.settings.runLimitUsd; boost = studio.settings.boost }
    }
    private var placeholder: String {
        switch type {
        case "arena", "fuse": "Prompt for every model"
        case "refine": "The request to answer"
        case "proof": "One prompt per line, 1 to 8 of the kind you really ask"
        default: "Goal, with anything it must include"
        }
    }
    private var many: Bool { type == "arena" || type == "fuse" }
    private var prompts: [String] { goal.components(separatedBy: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty } }
    /// The tools on this Mac that can change files in a folder.
    private var workers: [Model] {
        let able = Set(studio.engines.helper.clis.filter { $0.works == true }.map(\.id))
        return studio.models("text").filter { model in
            guard model.engine == "cli" else { return false }
            return able.contains(String(model.id.dropFirst("cli:".count).split(separator: "/").first ?? ""))
        }
    }

    /// Stays in view, however long the form is.
    private var startBar: some View {
        VStack(spacing: 0) {
            Divider()
            HStack(spacing: 14) {
                if studio.canAsk { Text(hint).foregroundStyle(Theme.quiet) }
                else {
                    Text("This needs a Venice API key or a model on this Mac.")
                    Button("Add API key") { studio.settingsOpen = true }
                    Button("Engines") { studio.section = .engines }
                }
                Spacer()
                Button("Start") { start() }.primaryAction().controlSize(.large).help("Start (⌘Return)").keyboardShortcut(.return, modifiers: .command).disabled(!ready)
            }.padding(.horizontal, 28).padding(.vertical, 12).frame(maxWidth: 860).frame(maxWidth: .infinity)
        }.background(.bar)
    }
    private var hint: String {
        if type == "code", !studio.engines.helper.running { return "Connect the helper on the Engines page first." }
        if type == "code", workers.isEmpty { return "The helper found no tool that can work in a folder." }
        if goal.isEmpty { return ["arena", "fuse", "refine", "proof"].contains(type) ? "Write a prompt to start." : "Write a goal to start." }
        if many, !(2...6).contains(contenders.count) { return "Choose 2 to 6 models." }
        if type == "proof", prompts.count > 8 { return "Use 8 prompts at most." }
        if type == "code", folder == nil { return "Choose the project's folder." }
        return isFree ? "Doesn't use your Venice balance." : "Uses the API, billed to your Venice balance."
    }

    private func row<Content: View>(_ name: String, @ViewBuilder _ content: () -> Content) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(name).foregroundStyle(Theme.quiet).frame(width: 74, alignment: .leading).accessibilityHidden(true)
            content()
        }
    }

    @ViewBuilder private var details: some View {
        VStack(alignment: .leading, spacing: 14) {
            switch type {
            case "build":
                row("Builder") { ModelMenu(title: "Builder", selection: $model).labelsHidden().fixedSize() }
                row("Reviewer") { ModelMenu(title: "Reviewer", none: "No reviewer", selection: $reviewer).labelsHidden().fixedSize() }
                row("Rounds") { Stepper("Up to \(rounds) rounds", value: $rounds, in: 1...10) }
            case "arena", "fuse":
                Text("Models (choose 2 to 6)").font(.headline)
                ScrollView {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 200), alignment: .leading)], alignment: .leading) {
                        ForEach(studio.models("text")) { item in
                            Toggle(item.title, isOn: member(item.id, of: $contenders)).lineLimit(1).disabled(contenders.count >= 6 && !contenders.contains(item.id)).help(item.priceLine ?? "")
                        }
                    }
                }.frame(maxHeight: 190)
                if type == "arena" { row("Judge") { ModelMenu(title: "Judge", none: "No judge, I'll compare them", selection: $judge).labelsHidden().fixedSize() } }
                else { row("Lead") { ModelMenu(title: "Lead", selection: $model).labelsHidden().fixedSize(); Text("writes the final answer").foregroundStyle(Theme.quiet) } }
                row("Boost") { BoostMenu(boost: $boost) }
            case "refine": refineDetails
            case "proof":
                row("Model") { ModelMenu(selection: $model).labelsHidden().fixedSize() }
                row("Judge") { ModelMenu(title: "Judge", none: "Choose for me", selection: $judge).labelsHidden().fixedSize() }
                row("Boost") { BoostMenu(boost: $boost) }
            case "code": codeDetails
            case "crew":
                Picker("Order", selection: $panel) { Text("One after another").tag(false); Text("Side by side, the last one merges").tag(true) }
                ForEach($members) { $item in
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            TextField("Name", text: $item.name).frame(width: 150)
                            ModelMenu(selection: $item.model).labelsHidden().fixedSize()
                            Spacer()
                            if members.count > 2 { Button("Remove", systemImage: "trash") { members.removeAll { $0.id == item.id } }.quietIcon("Remove this agent") }
                        }
                        TextField("Role", text: $item.role, axis: .vertical).lineLimit(1...4)
                        ToolMenu(tools: $item.tools, folder: $folder)
                    }.card(padding: 12)
                }
                if members.count < 8 { Button("Add an agent", systemImage: "plus") { members.append(Member(name: "Agent \(members.count + 1)", role: "")) }.buttonStyle(.borderless) }
            default:
                row("Model") { ModelMenu(selection: $model).labelsHidden().fixedSize() }
                row("Tools") { ToolMenu(tools: $tools, folder: $folder) }
                row("Boost") { BoostMenu(boost: $boost) }
            }
            if type != "arena" {
                row("Limits") {
                    Stepper("Stop at \(Format.usd(limit))", value: $limit, in: 0.25...50, step: 0.25)
                    Stepper("or \(steps) steps", value: $steps, in: 2...100, step: 2).padding(.leading, 8)
                }
            }
        }.frame(maxWidth: .infinity, alignment: .leading).card(padding: 16)
    }

    @ViewBuilder private var refineDetails: some View {
        row("Writer") { ModelMenu(title: "Writer", selection: $model).labelsHidden().fixedSize() }
        row("Critic") { ModelMenu(title: "Critic", none: "Choose for me", selection: $judge).labelsHidden().fixedSize() }
        row("Rounds") { Stepper("Up to \(min(rounds, 6)) rounds", value: $rounds, in: 1...6) }
        row("Boost") { BoostMenu(boost: $boost) }
        PromptBox(text: $startFrom, placeholder: "An answer to start from, such as one copied from Venice (optional)", minHeight: 70, maxHeight: 200)
    }
    @ViewBuilder private var codeDetails: some View {
        row("Tool") {
            Picker("Tool", selection: $worker) {
                Text(workers.first?.title ?? "None found").tag(String?.none)
                ForEach(workers.dropFirst()) { tool in Text(tool.title).tag(String?.some(tool.id)) }
            }.labelsHidden().fixedSize()
        }
        row("Folder") {
            Button(folder.map { ($0 as NSString).lastPathComponent } ?? "Choose…", systemImage: "folder") { if let path = studio.chooseFolder() { folder = path } }
                .help(folder ?? "The project to work on").disabled(!studio.engines.helper.running)
        }
        row("Check") { TextField("Check", text: $check, prompt: Text("A command that must pass, like npm test (optional)")).textFieldStyle(.roundedBorder).labelsHidden() }
        row("Reviewer") { ModelMenu(title: "Reviewer", none: "No reviewer", selection: $reviewer).labelsHidden().fixedSize() }
        row("Rounds") { Stepper("Up to \(rounds) rounds", value: $rounds, in: 1...10) }
        Text("The tool changes files in this folder by its own rules and with your own account for it. You see every change, and git can undo them if the project uses it.")
            .font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
    }
    private func member(_ value: String, of set: Binding<Set<String>>) -> Binding<Bool> {
        Binding(get: { set.wrappedValue.contains(value) }, set: { if $0 { set.wrappedValue.insert(value) } else { set.wrappedValue.remove(value) } })
    }
    private func resolve(_ choice: String?) -> String? {
        choice ?? (type == "build" ? studio.settings.buildModel : nil) ?? studio.settings.defaultModel ?? studio.models("text").first(where: \.usesTools)?.id ?? studio.models("text").first?.id
    }
    private var ready: Bool {
        guard studio.canAsk, !goal.isEmpty, resolve(model) != nil else { return false }
        return switch type {
        case "arena", "fuse": (2...6).contains(contenders.count)
        case "proof": (1...8).contains(prompts.count)
        case "code": folder != nil && !workers.isEmpty
        default: true
        }
    }
    /// Whether every model this run would ask costs nothing on Venice.
    private var isFree: Bool {
        var asked: [String?]
        switch type {
        case "arena", "fuse": asked = contenders.map(Optional.some) + [type == "fuse" ? resolve(model) : judge]
        case "crew": asked = members.map { resolve($0.model) }
        case "code": asked = [worker ?? workers.first?.id, reviewer]
        case "build": asked = [resolve(model), reviewer]
        case "refine", "proof": asked = [resolve(model), judge ?? studio.settings.criticModel]
        default: asked = [resolve(model)]
        }
        asked.removeAll { $0 == nil }
        return asked.allSatisfy { id in studio.models.first { $0.id == id }?.isFree ?? false }
    }
    private func used(_ tools: Set<String>) -> JSONValue {
        .array(tools.filter { folder != nil || !ToolList.onDisk.contains($0) }.sorted().map { .string($0) })
    }

    private func start() {
        guard let main = resolve(model) else { return }
        // Only once the run has started, so that a refused run doesn't lose what was written.
        let clear: @MainActor () -> Void = { drafts.goal = "" }
        let limits: JSONValue = ["max_usd": .number(limit), "max_steps": .number(Double(steps))]
        switch type {
        case "build":
            studio.startRun(["type": "build", "goal": .string(goal), "model": .string(main), "reviewer_model": .optional(reviewer), "max_rounds": .number(Double(rounds)), "limits": limits], onStart: clear)
        case "arena":
            studio.startRun(["type": "arena", "prompt": .string(goal), "models": .array(contenders.sorted().map { .string($0) }), "judge_model": .optional(judge), "boost": boost.json], onStart: clear)
        case "crew":
            let crew = members.map { item -> JSONValue in
                ["name": .string(item.name), "role": .string(item.role), "model": .string(resolve(item.model) ?? main), "tools": used(item.tools)]
            }
            studio.startRun(["type": "crew", "goal": .string(goal), "members": .array(crew), "mode": panel ? "panel" : "relay", "folder": .optional(folder), "limits": limits], onStart: clear)
        case "fuse":
            studio.startRun(["type": "fuse", "prompt": .string(goal), "models": .array(contenders.sorted().map { .string($0) }), "lead_model": .string(main), "boost": boost.json, "limits": limits], onStart: clear)
        case "refine":
            studio.startRun(["type": "refine", "prompt": .string(goal), "answer": .optional(startFrom.isEmpty ? nil : startFrom), "model": .string(main), "critic_model": .optional(judge),
                             "rounds": .number(Double(min(rounds, 6))), "boost": boost.json, "limits": limits], onStart: { clear(); startFrom = "" })
        case "proof":
            var full = boost
            full.on = true
            let picked = judge ?? studio.settings.criticModel ?? main
            studio.startRun(["type": "proof", "prompts": .array(prompts.map { .string($0) }), "model": .string(main), "judge_model": .string(picked), "boost": full.json, "limits": limits], onStart: clear)
        case "code":
            guard let folder, let tool = worker ?? workers.first?.id else { return }
            studio.startRun(["type": "code", "goal": .string(goal), "folder": .string(folder), "model": .string(tool), "check": .optional(check.isEmpty ? nil : check),
                             "reviewer_model": .optional(reviewer), "max_rounds": .number(Double(rounds)), "limits": limits], onStart: clear)
        default:
            studio.startRun(["type": "agent", "goal": .string(goal), "model": .string(main), "tools": used(tools), "boost": boost.json, "folder": .optional(folder), "limits": limits], onStart: clear)
        }
    }
}

private struct RunDetail: View {
    @Environment(Studio.self) private var studio
    var run: Run
    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                StatusDot(status: run.status)
                VStack(alignment: .leading, spacing: 2) {
                    Text(run.title).font(.title3.weight(.semibold)).lineLimit(1).help(run.title)
                    Text(subtitle).font(.callout).foregroundStyle(Theme.quiet).lineLimit(1)
                }
                Spacer()
                if run.isActive { Button("Stop", systemImage: "stop.fill") { studio.act { try await $0.run("run.cancel", ["id": .string(run.id)]) } } }
                if let id = run.artifact { Button("Open in Lab", systemImage: "testtube.2") { studio.openArtifact(id) } }
            }.padding(.horizontal, 20).frame(height: 44)
            Divider()
            ForEach(run.approvals.filter { $0.state == "open" }) { ApprovalCard(approval: $0, run: run.id) }
            if run.type == "arena" { arena } else { timeline }
        }
    }

    private var subtitle: String {
        var parts = [RunsView.names[run.type] ?? "Run", "\((run.usage.inputTokens + run.usage.outputTokens).formatted()) tokens", Format.usd(run.usage.costUsd)]
        if run.usage.unpricedCalls > 0 { parts.append("\(run.usage.unpricedCalls) calls with no known price") }
        return parts.joined(separator: ", ")
    }

    private var timeline: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 18) {
                ForEach(run.lanes) { lane in
                    if run.lanes.count > 1 { HStack { StatusDot(status: lane.status); Text(lane.name).font(.headline); Text(studio.modelName(lane.model)).foregroundStyle(Theme.quiet) }.padding(.top, 6) }
                    ForEach(lane.steps) { StepRow(step: $0) }
                }
                outcome
            }.padding(20).frame(maxWidth: 860, alignment: .leading).frame(maxWidth: .infinity)
        }.defaultScrollAnchor(.bottom)
    }

    /// The judge comes last. Its raw answer isn't one to compare: the ranking says it in words.
    private var judge: Lane? { run.lanes.last.flatMap { $0.name == "Judge" ? $0 : nil } }

    private var arena: some View {
        let contenders = judge == nil ? run.lanes : Array(run.lanes.dropLast())
        return VStack(spacing: 0) {
            GeometryReader { box in
                // The answers share the width, until they would be too narrow to read.
                let count = CGFloat(max(contenders.count, 1))
                let width = max(260, (box.size.width - 32 - 14 * (count - 1)) / count)
                ScrollView(.horizontal) {
                    HStack(alignment: .top, spacing: 14) {
                        ForEach(contenders) { lane in
                            VStack(alignment: .leading, spacing: 10) {
                                HStack { StatusDot(status: lane.status); Text(studio.modelName(lane.model)).font(.headline).lineLimit(1) }
                                ScrollView { VStack(alignment: .leading, spacing: 12) { ForEach(lane.steps) { MarkdownText(text: $0.text) } }.frame(maxWidth: .infinity, alignment: .leading) }
                            }.card().frame(width: width)
                        }
                    }.padding(16).frame(height: box.size.height)
                }
            }
            if run.isActive, judge?.status == "running" {
                Divider()
                HStack(spacing: 10) { StatusDot(status: "running"); Text("The judge is ranking the answers") }.padding(16).frame(maxWidth: .infinity, alignment: .leading)
            }
            if run.result != nil || run.reason != nil { Divider(); ScrollView { outcome.padding(16) }.frame(maxHeight: 200) }
        }
    }

    /// A ranking lists models by their ids, like "1. model-id: reason".
    private func named(_ result: String) -> String {
        guard run.type == "arena" else { return result }
        return result.components(separatedBy: "\n").map { line -> String in
            guard let start = line.range(of: ". ")?.upperBound else { return line }
            let rest = line[start...]
            guard let lane = run.lanes.first(where: { rest == $0.model || rest.hasPrefix($0.model + ": ") }) else { return line }
            return String(line[..<start]) + studio.modelName(lane.model) + String(rest.dropFirst(lane.model.count))
        }.joined(separator: "\n")
    }

    @ViewBuilder private var outcome: some View {
        if let reason = run.reason, !run.isActive, run.status != "done" { Label(reason, systemImage: "info.circle").foregroundStyle(Theme.quiet).frame(maxWidth: .infinity, alignment: .leading) }
        if let result = run.result, !run.isActive {
            VStack(alignment: .leading, spacing: 8) { Text(run.type == "arena" ? "Judge's ranking" : "Result").font(.headline); MarkdownText(text: named(result)) }.frame(maxWidth: .infinity, alignment: .leading).card(padding: 16)
        }
    }
}

struct StepRow: View {
    var step: RunStep
    @State private var open = false
    /// Text that three lines can't hold also needs a way to be read.
    private var cutShort: Bool { step.kind != "say" && (step.text.count > 280 || step.text.filter { $0 == "\n" }.count > 2) }
    static let symbols = ["think": "brain", "say": "text.bubble", "tool": "wrench.and.screwdriver", "test": "testtube.2", "note": "info.circle"]
    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            if step.status == "done" { Image(systemName: Self.symbols[step.kind] ?? "circle").foregroundStyle(Theme.quiet).frame(width: 18).accessibilityHidden(true) } else { StatusDot(status: step.status) }
            VStack(alignment: .leading, spacing: 6) {
                Text(step.title).fontWeight(.medium)
                if step.kind == "say" { MarkdownText(text: step.text) }
                else if !step.text.isEmpty { Text(step.text).font(.callout).foregroundStyle(Theme.quiet).lineLimit(open ? nil : 3).textSelection(.enabled) }
                let detail = step.detail ?? ""
                if !detail.isEmpty || cutShort {
                    Button(open ? "Show less" : "Show more") { open.toggle() }.buttonStyle(.borderless).font(.callout)
                    if open, !detail.isEmpty { ScrollView { Text(detail).font(.system(size: 11.5, design: .monospaced)).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading) }.frame(maxHeight: 260).card(padding: 10) }
                }
            }.frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

struct ApprovalCard: View {
    @Environment(Studio.self) private var studio
    var approval: Approval
    var run: String
    private var question: String {
        let price = approval.costUsd.map(Format.usd) ?? "an unknown price"
        return switch approval.tool {
        case "read_page": "Read a page on \(approval.host ?? "a website") for about \(price)?"
        case "web_search": "Search the web for about \(price)?"
        case "make_image": "Make an image for \(price)?"
        case "remember": "Remember this?"
        case "write_disk": "Write this file?"
        case "edit_disk": "Change this file?"
        case "run_command": "Run this command?"
        case "mcp_tools": "Use one of your own tools?"
        case "ask_model": "Ask another model for about \(price)?"
        default: "Allow “\(ToolList.names[approval.tool] ?? approval.tool)”?"
        }
    }
    var body: some View {
        HStack(alignment: .top, spacing: 14) {
            Image(systemName: "hand.raised.fill").font(.title2).foregroundStyle(Theme.accent).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                Text(question).fontWeight(.semibold)
                Text(approval.summary).font(.callout).foregroundStyle(Theme.quiet).lineLimit(3).textSelection(.enabled)
                if let detail = approval.detail, !detail.isEmpty {
                    ScrollView { Text(detail).font(.system(size: 11.5, design: .monospaced)).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading) }.frame(maxHeight: 220).card(padding: 10)
                }
                HStack {
                    Button("Allow once") { studio.decide(approval, "once", run: run) }.primaryAction()
                    if approval.onceOnly != true { Button("Allow for this run") { studio.decide(approval, "always_this_run", run: run) } }
                    Button("Don't allow") { studio.decide(approval, "deny", run: run) }
                }.padding(.top, 4)
            }
            Spacer(minLength: 0)
        }.padding(.horizontal, 20).padding(.vertical, 14).background(Theme.accent.opacity(0.1))
    }
}
