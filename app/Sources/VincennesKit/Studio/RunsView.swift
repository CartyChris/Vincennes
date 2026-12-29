import SwiftUI

struct RunsView: View {
    @Environment(Studio.self) private var studio
    var body: some View {
        HSplitView {
            VStack(spacing: 0) {
                Button { studio.run = nil; studio.newRunOpen = true } label: { Label("New run", systemImage: "plus").frame(maxWidth: .infinity) }.padding(10)
                List(selection: Binding(get: { studio.newRunOpen ? nil : studio.run?.id }, set: { if let id = $0 { studio.openRun(id) } })) {
                    ForEach(studio.runs) { run in
                        HStack(spacing: 8) {
                            StatusDot(status: run.status)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(run.title).lineLimit(1)
                                Text("\(Self.names[run.type] ?? run.type), \(Format.when(run.updatedAt))").font(.caption).foregroundStyle(.secondary)
                            }
                        }.tag(run.id).contextMenu { Button("Delete", role: .destructive) { delete(run.id) } }
                    }
                }.listStyle(.sidebar)
            }.frame(minWidth: 210, idealWidth: 250, maxWidth: 360)
            Group { if let run = studio.run, !studio.newRunOpen { RunDetail(run: run) } else { NewRun() } }.frame(minWidth: 520, maxWidth: .infinity, maxHeight: .infinity)
        }
    }
    private func delete(_ id: String) {
        studio.act { bridge in
            try await bridge.run("run.delete", ["id": .string(id)])
            if studio.run?.id == id { studio.run = nil }
            studio.runs = try await bridge.call("run.list")
        }
    }
    static let names = ["build": "Build and test", "arena": "Compare models", "crew": "Crew", "agent": "Agent"]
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
    @State private var goal = ""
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

    static let kinds: [(String, String, String, String)] = [
        ("build", "Build and test", "hammer", "Writes an app or page, tests it in the Lab and repairs it until it passes."),
        ("arena", "Compare models", "square.split.2x1", "Gives one prompt to several models at once. A judge can rank them blind."),
        ("crew", "Crew", "person.3", "Several agents with their own roles, one after another or side by side."),
        ("agent", "Agent", "sparkle.magnifyingglass", "One agent that searches, reads, writes files and tests its work."),
    ]
    static let toolNames = [("web_search", "Search the web"), ("read_page", "Read web pages"), ("write_file", "Write files"), ("read_file", "Read its files"),
                            ("list_files", "List its files"), ("test_artifact", "Test in the Lab"), ("make_image", "Make images")]

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                Text("What should Venice work on?").font(.largeTitle.bold())
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 230), spacing: 12)], spacing: 12) {
                    ForEach(Self.kinds, id: \.0) { kind in
                        Button { type = kind.0 } label: {
                            VStack(alignment: .leading, spacing: 6) {
                                Label(kind.1, systemImage: kind.2).font(.headline)
                                Text(kind.3).font(.callout).foregroundStyle(.secondary).multilineTextAlignment(.leading).fixedSize(horizontal: false, vertical: true)
                                Spacer(minLength: 0)
                            }.frame(maxWidth: .infinity, minHeight: 78, alignment: .topLeading).card()
                                .overlay(RoundedRectangle(cornerRadius: Theme.radius, style: .continuous).strokeBorder(type == kind.0 ? Theme.accent : .clear, lineWidth: 2))
                        }.buttonStyle(.plain).accessibilityAddTraits(type == kind.0 ? .isSelected : [])
                    }
                }
                PromptBox(text: $goal, placeholder: type == "arena" ? "Prompt for every model" : "Goal, with anything it must include", minHeight: 120)
                details
                HStack(spacing: 16) {
                    Button("Start") { start() }.buttonStyle(.borderedProminent).controlSize(.large).keyboardShortcut(.return, modifiers: .command).disabled(!ready)
                    if !studio.hasKey { Text("Needs your Venice API key."); Button("Add API key") { studio.settingsOpen = true } }
                    else { Text("Uses the API, billed to your Venice balance.").foregroundStyle(.secondary) }
                }
            }.padding(28).frame(maxWidth: 860, alignment: .leading).frame(maxWidth: .infinity)
        }.onAppear { limit = studio.settings.runLimitUsd }
    }

    @ViewBuilder private var details: some View {
        VStack(alignment: .leading, spacing: 14) {
            switch type {
            case "build":
                ModelMenu(title: "Builder", selection: $model)
                ModelMenu(title: "Reviewer", none: "No reviewer", selection: $reviewer)
                Stepper("Up to \(rounds) rounds", value: $rounds, in: 1...10)
            case "arena":
                Text("Models (choose 2 to 6)").font(.headline)
                ScrollView {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 200), alignment: .leading)], alignment: .leading) {
                        ForEach(studio.models("text")) { item in
                            Toggle(item.title, isOn: member(item.id, of: $contenders)).lineLimit(1).disabled(contenders.count >= 6 && !contenders.contains(item.id)).help(item.priceLine ?? "")
                        }
                    }
                }.frame(maxHeight: 190)
                ModelMenu(title: "Judge", none: "No judge, I'll compare them", selection: $judge)
            case "crew":
                Picker("Order", selection: $panel) { Text("One after another").tag(false); Text("Side by side, the last one merges").tag(true) }
                ForEach($members) { $item in
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            TextField("Name", text: $item.name).frame(width: 150)
                            ModelMenu(selection: $item.model).labelsHidden()
                            Spacer()
                            if members.count > 2 { Button("Remove", systemImage: "trash") { members.removeAll { $0.id == item.id } }.labelStyle(.iconOnly).buttonStyle(.borderless) }
                        }
                        TextField("Role", text: $item.role, axis: .vertical).lineLimit(1...4)
                        toolPicker($item.tools)
                    }.card(padding: 12)
                }
                if members.count < 8 { Button("Add an agent", systemImage: "plus") { members.append(Member(name: "Agent \(members.count + 1)", role: "")) }.buttonStyle(.borderless) }
            default:
                ModelMenu(selection: $model, toolsOnly: true)
                toolPicker($tools)
            }
            if type != "arena" {
                HStack(spacing: 24) {
                    Stepper("Stop at \(Format.usd(limit))", value: $limit, in: 0.25...50, step: 0.25)
                    Stepper("or \(steps) steps", value: $steps, in: 2...100, step: 2)
                }
            }
        }.card(padding: 16)
    }

    private func toolPicker(_ selection: Binding<Set<String>>) -> some View {
        Menu("Tools: \(selection.wrappedValue.isEmpty ? "none" : "\(selection.wrappedValue.count)")") {
            ForEach(Self.toolNames, id: \.0) { tool in Toggle(tool.1, isOn: member(tool.0, of: selection)) }
        }.fixedSize()
    }
    private func member(_ value: String, of set: Binding<Set<String>>) -> Binding<Bool> {
        Binding(get: { set.wrappedValue.contains(value) }, set: { if $0 { set.wrappedValue.insert(value) } else { set.wrappedValue.remove(value) } })
    }
    private func resolve(_ choice: String?) -> String? {
        choice ?? (type == "build" ? studio.settings.buildModel : nil) ?? studio.settings.defaultModel ?? studio.models("text").first(where: \.usesTools)?.id ?? studio.models("text").first?.id
    }
    private var ready: Bool { studio.hasKey && !goal.isEmpty && (type != "arena" || (2...6).contains(contenders.count)) && resolve(model) != nil }

    private func start() {
        guard let main = resolve(model) else { return }
        let limits: JSONValue = ["max_usd": .number(limit), "max_steps": .number(Double(steps))]
        switch type {
        case "build":
            studio.startRun(["type": "build", "goal": .string(goal), "model": .string(main), "reviewer_model": .optional(reviewer), "max_rounds": .number(Double(rounds)), "limits": limits])
        case "arena":
            studio.startRun(["type": "arena", "prompt": .string(goal), "models": .array(contenders.sorted().map { .string($0) }), "judge_model": .optional(judge)])
        case "crew":
            let crew = members.map { item -> JSONValue in
                ["name": .string(item.name), "role": .string(item.role), "model": .string(resolve(item.model) ?? main), "tools": .array(item.tools.sorted().map { .string($0) })]
            }
            studio.startRun(["type": "crew", "goal": .string(goal), "members": .array(crew), "mode": panel ? "panel" : "relay", "limits": limits])
        default:
            studio.startRun(["type": "agent", "goal": .string(goal), "model": .string(main), "tools": .array(tools.sorted().map { .string($0) }), "limits": limits])
        }
        goal = ""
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
                    Text(run.title).font(.title3.weight(.semibold)).lineLimit(1)
                    Text(subtitle).font(.caption).foregroundStyle(.secondary)
                }
                Spacer()
                if run.isActive { Button("Stop", systemImage: "stop.fill") { studio.act { try await $0.run("run.cancel", ["id": .string(run.id)]) } } }
                if let id = run.artifact { Button("Open in Lab", systemImage: "testtube.2") { studio.openArtifact(id) } }
            }.padding(14)
            Divider()
            ForEach(run.approvals.filter { $0.state == "open" }) { ApprovalCard(approval: $0) }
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
                    if run.lanes.count > 1 { HStack { StatusDot(status: lane.status); Text(lane.name).font(.headline); Text(studio.modelName(lane.model)).foregroundStyle(.secondary) }.padding(.top, 6) }
                    ForEach(lane.steps) { StepRow(step: $0) }
                }
                outcome
            }.padding(20).frame(maxWidth: 860, alignment: .leading).frame(maxWidth: .infinity)
        }.defaultScrollAnchor(.bottom)
    }

    private var arena: some View {
        VStack(spacing: 0) {
            ScrollView(.horizontal) {
                HStack(alignment: .top, spacing: 14) {
                    ForEach(run.lanes) { lane in
                        VStack(alignment: .leading, spacing: 10) {
                            HStack { StatusDot(status: lane.status); Text(studio.modelName(lane.model)).font(.headline).lineLimit(1) }
                            ScrollView { VStack(alignment: .leading, spacing: 12) { ForEach(lane.steps) { MarkdownText(text: $0.text) } }.frame(maxWidth: .infinity, alignment: .leading) }
                        }.card().frame(width: 360)
                    }
                }.padding(16)
            }
            if run.result != nil || run.reason != nil { Divider(); ScrollView { outcome.padding(16) }.frame(maxHeight: 220) }
        }
    }

    @ViewBuilder private var outcome: some View {
        if let reason = run.reason, !run.isActive, run.status != "done" { Label(reason, systemImage: "info.circle").foregroundStyle(.secondary) }
        if let result = run.result, !run.isActive {
            VStack(alignment: .leading, spacing: 8) { Text(run.type == "arena" ? "Judge's ranking" : "Result").font(.headline); MarkdownText(text: result) }.card(padding: 16)
        }
    }
}

private struct StepRow: View {
    var step: RunStep
    @State private var open = false
    static let symbols = ["think": "brain", "say": "text.bubble", "tool": "wrench.and.screwdriver", "test": "testtube.2", "note": "info.circle"]
    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            if step.status == "done" { Image(systemName: Self.symbols[step.kind] ?? "circle").foregroundStyle(.secondary).frame(width: 18) } else { StatusDot(status: step.status) }
            VStack(alignment: .leading, spacing: 6) {
                Text(step.title).fontWeight(.medium)
                if step.kind == "say" { MarkdownText(text: step.text) }
                else if !step.text.isEmpty { Text(step.text).font(.callout).foregroundStyle(.secondary).lineLimit(open ? nil : 3).textSelection(.enabled) }
                if let detail = step.detail, !detail.isEmpty {
                    Button(open ? "Less" : "More") { open.toggle() }.buttonStyle(.link).font(.callout)
                    if open { ScrollView { Text(detail).font(.system(size: 11.5, design: .monospaced)).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading) }.frame(maxHeight: 260).card(padding: 10) }
                }
            }.frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

private struct ApprovalCard: View {
    @Environment(Studio.self) private var studio
    var approval: Approval
    private var question: String {
        let price = approval.costUsd.map(Format.usd) ?? "an unknown price"
        return switch approval.tool {
        case "read_page": "Read a page on \(approval.host ?? "a website") for about \(price)?"
        case "web_search": "Search the web for about \(price)?"
        default: "Make an image for \(price)?"
        }
    }
    var body: some View {
        HStack(spacing: 14) {
            Image(systemName: "hand.raised.fill").font(.title2).foregroundStyle(Theme.accent)
            VStack(alignment: .leading, spacing: 3) {
                Text(question).fontWeight(.semibold)
                Text(approval.summary).font(.callout).foregroundStyle(.secondary).lineLimit(3)
            }
            Spacer()
            Button("Don't allow") { studio.decide(approval, "deny") }
            Button("Allow for this run") { studio.decide(approval, "always_this_run") }
            Button("Allow once") { studio.decide(approval, "once") }.buttonStyle(.borderedProminent)
        }.padding(14).background(Theme.accent.opacity(0.1))
    }
}
