import SwiftUI

/// The studio, laid over Venice's site.
struct StudioPanel: View {
    @Environment(Studio.self) private var studio
    var body: some View {
        @Bindable var studio = studio
        VStack(spacing: 0) {
            VStack(spacing: 10) {
                HStack(spacing: 6) {
                    Text("Studio").font(.headline)
                    Spacer()
                    Button { withAnimation(.snappy) { studio.panelDocked.toggle() } } label: {
                        Label(studio.panelDocked ? "Float" : "Dock", systemImage: studio.panelDocked ? "macwindow.on.rectangle" : "sidebar.trailing")
                    }
                    .buttonStyle(.bordered).controlSize(.small)
                    .help(studio.panelDocked ? "Float the panel over the page (⌥⌘J)" : "Dock the panel beside the page (⌥⌘J)")
                    .accessibilityLabel(studio.panelDocked ? "Float the panel over the page" : "Dock the panel beside the page")
                    Button("Hide panel", systemImage: "xmark") { withAnimation(.snappy) { studio.panelOpen = false } }.quietIcon("Hide the panel (⌘J)")
                }
                Picker("Panel", selection: $studio.panelTab) { ForEach(PanelTab.allCases) { Text($0.title).tag($0) } }
                    .segments()
            }
            .padding(.horizontal, 14).padding(.vertical, 12)
            Divider()
            switch studio.panelTab {
            case .compose: ComposePanel()
            case .relay: RelayPanel()
            case .check: CheckPanel()
            case .lab: LabPanel()
            }
        }
    }
}

private struct ComposePanel: View {
    @Environment(Studio.self) private var studio
    @State private var prompt: Prompt?
    @State private var values: [String: String] = [:]
    @State private var added: [Used] = []
    @State private var busy = false

    var body: some View {
        @Bindable var studio = studio
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Menu {
                    ForEach(studio.prompts) { item in Button(item.title) { choose(item) } }
                } label: { Label(prompt?.title ?? "Start from a prompt", systemImage: "text.book.closed") }
                if let prompt, !prompt.variables.isEmpty {
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(prompt.variables, id: \.self) { name in
                            LabeledContent(name.replacingOccurrences(of: "_", with: " ").capitalized) {
                                TextField("", text: Binding(get: { values[name] ?? "" }, set: { values[name] = $0 }), axis: .vertical).lineLimit(1...4)
                            }
                        }
                        Button("Fill in") { fill(prompt) }.disabled(prompt.variables.contains { (values[$0] ?? "").isEmpty })
                    }.card(padding: 12)
                }
                PromptBox(text: $studio.draft, placeholder: "Write a prompt", minHeight: 150, maxHeight: 340)
                HStack {
                    BoostMenu(boost: studio.defaultBoost)
                    Button("Make it clearer", systemImage: "wand.and.stars") { rewrite() }.disabled(studio.draft.isEmpty || busy || !studio.canAsk)
                        .help(studio.canAsk ? "Has a model turn a rough request into a clear one" : "Needs a Venice API key or a model on this Mac")
                    if busy { ProgressView().controlSize(.small) }
                }
                Button { pasteIn() } label: { Label("Paste into Venice", systemImage: "arrow.left.to.line").frame(maxWidth: .infinity) }
                    .primaryAction().controlSize(.large).help("Paste into Venice (⌘Return)").keyboardShortcut(.return, modifiers: .command)
                    .disabled(studio.draft.isEmpty)
                if !added.isEmpty { UsedLine(used: added) }
                Text(studio.settings.boost.on ? "Click Venice's message box first. The boost is added below your words, where you can read it. You press Send there, on your Venice account and plan." : "Click Venice's message box first. You press Send there, on your Venice account and plan.")
                    .font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
                Divider()
                Button { runWithAPI() } label: { Label(studio.hasKey || !studio.canAsk ? "Send through the API instead" : "Ask a model on this Mac instead", systemImage: "paperplane") }.disabled(studio.draft.isEmpty)
                Text(!studio.hasKey && studio.canAsk ? "Opens a chat in Vincennes with one of your own models." : studio.hasKey ? "Opens a chat in Vincennes. It uses your API key and Venice bills it separately." : "This needs a Venice API key, which you can add in Settings.")
                    .font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
            }.padding(14)
        }
    }

    private func choose(_ item: Prompt) {
        prompt = item
        values = [:]
        if item.variables.isEmpty { studio.draft = item.body }
    }
    private func fill(_ item: Prompt) {
        let filled = values.mapValues { JSONValue.string($0) }
        studio.act { bridge in
            let answer: FilledPrompt = try await bridge.call("prompt.fill", ["body": .string(item.body), "values": .object(filled)])
            studio.draft = answer.text
        }
    }
    private func pasteIn() {
        guard studio.settings.boost.on else { added = []; _ = studio.paste(studio.draft); return }
        studio.act { _ in
            let whole = try await studio.composed(studio.draft)
            if studio.paste(whole.text) { added = whole.used }
        }
    }
    private struct Rewritten: Decodable, Sendable { var text: String }
    private func rewrite() {
        busy = true
        let before = studio.draft
        studio.act { bridge in
            defer { busy = false }
            let better: Rewritten = try await bridge.callAsync("boost.rewrite", ["text": .string(before)])
            if studio.draft == before { studio.draft = better.text }
        }
    }
    private func runWithAPI() {
        let text = studio.draft
        studio.chat = nil
        studio.section = .chats
        Task { if await studio.send(text) { studio.draft = "" } }
    }
}

/// Finds faults in an answer the person copied from Venice, and writes what to send next.
private struct CheckPanel: View {
    @Environment(Studio.self) private var studio
    @Environment(Drafts.self) private var drafts
    @State private var check: AnswerCheck?
    @State private var busy = false

    var body: some View {
        @Bindable var drafts = drafts
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text("Make an answer from Venice better").font(.headline)
                Text("Copy an answer on the page and bring it here. Vincennes finds what is wrong and writes the message that asks for the fixes.").font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
                TextField("What you asked (optional, for a better check)", text: $drafts.answerRequest, axis: .vertical).lineLimit(1...4).textFieldStyle(.roundedBorder)
                PromptBox(text: $drafts.answer, placeholder: "Venice's answer", minHeight: 110, maxHeight: 260)
                HStack {
                    Button("Use the clipboard", systemImage: "doc.on.clipboard") { if let text = NSPasteboard.general.string(forType: .string) { drafts.answer = text; look() } }
                    Spacer()
                    if busy { ProgressView().controlSize(.small) }
                }
                Button { criticise() } label: { Label("Check it with another model", systemImage: "checkmark.shield").frame(maxWidth: .infinity) }
                    .primaryAction().controlSize(.large).disabled(drafts.answer.isEmpty || busy || !studio.canAsk)
                if !studio.canAsk { Text("This needs a Venice API key or a model on this Mac. The plain checks below work without either.").font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true) }
                if let check {
                    CheckResult(check: check).card(padding: 12)
                    if let next = check.followUp {
                        Button { _ = studio.paste(next) } label: { Label("Paste the follow-up into Venice", systemImage: "arrow.left.to.line") }.help("Click Venice's message box first. You press Send.")
                    }
                }
                Divider()
                Text("Or work on it away from the page").font(.callout.weight(.semibold))
                Button("Refine it over several rounds", systemImage: "wand.and.stars") { refine() }.disabled(drafts.answer.isEmpty || drafts.answerRequest.isEmpty || !studio.canAsk)
                Text("Needs what you asked. A model writes, another criticises, and the best version wins.").font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
            }.padding(14)
        }
        .onChange(of: drafts.answer) { look() }
        .onAppear(perform: look)
    }

    /// Certain faults only: cut off, left out, sums that don't add up, code that isn't whole.
    private func look() {
        let text = drafts.answer
        if text.isEmpty { check = nil; return }
        studio.act { bridge in
            let found: AnswerCheck = try await bridge.call("answer.check", ["text": .string(text)])
            if drafts.answer == text { check = found }
        }
    }
    private func criticise() {
        busy = true
        let text = drafts.answer
        studio.act { bridge in
            defer { busy = false }
            check = try await bridge.callAsync("answer.critique", ["request": .string(drafts.answerRequest), "text": .string(text)])
        }
    }
    private func refine() {
        guard let model = studio.settings.defaultModel ?? studio.models("text").first?.id else { return }
        studio.startRun(["type": "refine", "prompt": .string(drafts.answerRequest), "answer": .string(drafts.answer), "model": .string(model), "boost": studio.settings.boost.json])
    }
}

/// Orchestrates the person's own Venice chat, with the person pressing Send each time.
private struct RelayPanel: View {
    @Environment(Studio.self) private var studio
    @Environment(Drafts.self) private var drafts
    @State private var more = ""
    @State private var critique: AnswerCheck?
    @State private var busy = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if let relay = studio.relay { active(relay) } else { setup }
            }.padding(14)
        }
        .onChange(of: studio.relay?.step) { critique = nil }
    }

    private var setup: some View {
        @Bindable var drafts = drafts
        @Bindable var studio = studio
        return VStack(alignment: .leading, spacing: 14) {
            Text("Work through a job in your own Venice chat").font(.headline)
            Text(studio.relayJob == .answer
                ? "Venice's model gets a better prompt and tools that run on this Mac. Vincennes writes each message and brings back the results. You press Send and Copy, because Venice asks that people use its site themselves."
                : "Vincennes writes each message, tests the code that comes back, and writes the fix. You press Send and Copy, because Venice asks that people use its site themselves.")
                .font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
            Picker("Job", selection: $studio.relayJob) { Text("Answer").tag(RelayJob.answer); Text("Build and test").tag(RelayJob.build); Text("Steps").tag(RelayJob.steps) }.segments()
            switch studio.relayJob {
            case .answer:
                PromptBox(text: $drafts.question, placeholder: "What do you want to know or get done?", minHeight: 110)
                HStack { BoostMenu(boost: studio.defaultBoost); Spacer() }
                ToolMenu(tools: $drafts.relayTools, folder: $drafts.relayFolder, workspace: false)
            case .build: PromptBox(text: $drafts.relayGoal, placeholder: "What should Venice build?", minHeight: 110)
            case .steps:
                ForEach(drafts.relaySteps.indices, id: \.self) { index in PromptBox(text: $drafts.relaySteps[index], placeholder: "Message \(index + 1)", minHeight: 56) }
                Button("Add a message", systemImage: "plus") { drafts.relaySteps.append("") }.buttonStyle(.borderless)
            }
            Button("Start") { start() }.primaryAction().controlSize(.large).disabled(!ready)
        }
    }

    private var ready: Bool {
        switch studio.relayJob {
        case .answer: !drafts.question.isEmpty
        case .build: !drafts.relayGoal.isEmpty
        case .steps: !drafts.relaySteps.allSatisfy(\.isEmpty)
        }
    }
    private func start() {
        switch studio.relayJob {
        case .answer:
            let folder = drafts.relayFolder
            studio.startRelay(question: drafts.question, tools: drafts.relayTools.filter { folder != nil || !ToolList.onDisk.contains($0) }.sorted(), folder: folder)
        case .build: studio.startRelay(goal: drafts.relayGoal)
        case .steps: studio.startRelay(steps: drafts.relaySteps.filter { !$0.isEmpty }, goal: "Steps")
        }
    }

    @ViewBuilder private func active(_ relay: Relay) -> some View {
        HStack {
            Text(relay.goal).font(.headline).lineLimit(3)
            Spacer()
            Button("End") { studio.endRelay() }.buttonStyle(.bordered).controlSize(.small).help("End this relay. Your Venice chat stays as it is.")
        }
        if relay.steps.count > 1 { ForEach(Array(relay.steps.enumerated()), id: \.offset) { index, step in
            HStack(alignment: .top, spacing: 10) {
                StatusDot(status: index < relay.step || relay.state == "done" ? "done" : index == relay.step ? "waiting" : "idle")
                Text(step.title).fontWeight(index == relay.step && relay.state != "done" ? .semibold : .regular)
            }.accessibilityElement(children: .combine)
        } }
        Divider()
        switch relay.state {
        case "ready":
            if let step = relay.currentStep {
                ScrollView { Text(step.prompt).font(.callout).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading) }.frame(maxHeight: 260).card(padding: 10)
            }
            Text("Click Venice's message box, then paste. You press Send.").font(.callout).foregroundStyle(Theme.quiet)
            Button { studio.pasteRelayStep() } label: { Label("Paste this message", systemImage: "arrow.left.to.line").frame(maxWidth: .infinity) }
                .primaryAction().controlSize(.large)
        case "waiting_copy":
            Label("Press Send in Venice. When it has answered, copy \(relay.kind == "build" ? "the code" : "the answer").", systemImage: "doc.on.doc")
                .fixedSize(horizontal: false, vertical: true)
            Text("Vincennes then offers to use the copy, at the top of the page.").font(.callout).foregroundStyle(Theme.quiet)
            VStack(alignment: .leading, spacing: 8) {
                Button("Use what's on the clipboard") { if let text = NSPasteboard.general.string(forType: .string) { studio.captureForRelay(text) } }
                Button("Paste again") { studio.pasteRelayStep() }
            }
        case "testing":
            HStack { ProgressView().controlSize(.small); Text("Testing what Venice wrote") }
        case "working": tools(relay)
        default: finished(relay)
        }
    }

    /// The model on the site asked for tools. They run here, after the person allows what needs it.
    @ViewBuilder private func tools(_ relay: Relay) -> some View {
        HStack { ProgressView().controlSize(.small); Text(relay.steps.isEmpty ? "Reading what your tools can do" : "Using the tools that Venice's model asked for") }
        if let id = relay.run {
            if let run = studio.sideRuns[id] {
                ForEach(run.lanes.flatMap(\.steps)) { StepRow(step: $0) }
                ForEach(run.approvals.filter { $0.state == "open" }) { approval in
                    ApprovalCard(approval: approval, run: run.id).clipShape(RoundedRectangle(cornerRadius: Theme.radius, style: .continuous))
                }
            } else { Color.clear.frame(height: 1).onAppear { studio.loadSideRun(id) } }
        }
    }

    @ViewBuilder private func finished(_ relay: Relay) -> some View {
        if relay.kind == "agent" {
            let check = critique ?? relay.check
            Label("Venice has answered", systemImage: "checkmark.seal.fill").font(.headline)
            if let check {
                CheckResult(check: check).card(padding: 12)
                if let next = check.followUp { Button("Ask Venice for the fixes") { studio.followUp(next) }.primaryAction() }
            }
            HStack {
                Button("Check it with another model", systemImage: "checkmark.shield") { criticise(relay) }.disabled(busy || !studio.canAsk)
                if busy { ProgressView().controlSize(.small) }
            }
            PromptBox(text: $more, placeholder: "Ask something more in the same chat", minHeight: 56)
            Button("Continue") { studio.followUp(more); more = "" }.disabled(more.isEmpty)
            Divider()
        } else {
            Label(relay.kind == "build" ? "Every check passed" : "All messages are done", systemImage: "checkmark.seal.fill").font(.headline)
        }
        HStack {
            if let id = relay.artifact { Button("Open in Lab") { studio.openArtifact(id) } }
            Button("Start another") { studio.relay = nil; drafts.relayGoal = ""; drafts.question = ""; drafts.relaySteps = ["", ""] }
        }
    }
    private func criticise(_ relay: Relay) {
        guard let answer = relay.currentStep?.answer else { return }
        busy = true
        studio.act { bridge in
            defer { busy = false }
            critique = try await bridge.callAsync("answer.critique", ["request": .string(relay.goal), "text": .string(answer)])
        }
    }
}

private struct LabPanel: View {
    @Environment(Studio.self) private var studio
    var body: some View {
        if let artifact = studio.artifact {
            VStack(spacing: 0) {
                HStack {
                    Text(artifact.title).font(.headline).lineLimit(1)
                    Spacer()
                    Button("Open full Lab", systemImage: "arrow.up.left.and.arrow.down.right") { studio.section = .lab }.quietIcon("Open in the full Lab (⌘4)")
                }.padding(.leading, 14).padding(.trailing, 10).padding(.vertical, 6)
                // Laid out a little wider than the panel, so that more of the page shows.
                LabPreview(artifact: artifact, version: artifact.current, width: 520).id("\(artifact.id)-\(artifact.current)").frame(minHeight: 180)
                Divider()
                ScrollView { VerdictView(artifact: artifact, version: artifact.current, compact: true).padding(14) }.frame(maxHeight: 210)
            }
        } else {
            EmptyState(symbol: "testtube.2", title: "Nothing in the Lab yet", text: "Copy code from Venice's answer and press Test in Lab, or paste some here.") {
                Button("Paste code") {
                    studio.labFromText(NSPasteboard.general.string(forType: .string) ?? "", source: ["type": "manual"], inPanel: true)
                }
            }
        }
    }
}
