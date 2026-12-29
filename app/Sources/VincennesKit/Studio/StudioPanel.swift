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
            case .lab: LabPanel()
            }
        }
    }
}

private struct ComposePanel: View {
    @Environment(Studio.self) private var studio
    @State private var prompt: Prompt?
    @State private var values: [String: String] = [:]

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
                Button { studio.paste(studio.draft) } label: { Label("Paste into Venice", systemImage: "arrow.left.to.line").frame(maxWidth: .infinity) }
                    .primaryAction().controlSize(.large).help("Paste into Venice (⌘Return)").keyboardShortcut(.return, modifiers: .command)
                    .disabled(studio.draft.isEmpty)
                Text("Click Venice's message box first. You press Send there, on your Venice account and plan.")
                    .font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
                Divider()
                Button { runWithAPI() } label: { Label("Send through the API instead", systemImage: "paperplane") }.disabled(studio.draft.isEmpty)
                Text(studio.hasKey ? "Opens a chat in Vincennes. It uses your API key and Venice bills it separately." : "This needs a Venice API key, which you can add in Settings.")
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
    private func runWithAPI() {
        let text = studio.draft
        studio.chat = nil
        studio.section = .chats
        Task { if await studio.send(text) { studio.draft = "" } }
    }
}

/// Orchestrates the person's own Venice chat, with the person pressing Send each time.
private struct RelayPanel: View {
    @Environment(Studio.self) private var studio
    @Environment(Drafts.self) private var drafts
    @State private var building = true

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if let relay = studio.relay { active(relay) } else { setup }
            }.padding(14)
        }
    }

    private var setup: some View {
        @Bindable var drafts = drafts
        return VStack(alignment: .leading, spacing: 14) {
            Text("Work through a job in your own Venice chat").font(.headline)
            Text("Vincennes writes each message, tests the code that comes back, and writes the fix. You press Send and Copy, because Venice asks that people use its site themselves.")
                .font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
            Picker("Job", selection: $building) { Text("Build and test").tag(true); Text("List of steps").tag(false) }.segments()
            if building { PromptBox(text: $drafts.relayGoal, placeholder: "What should Venice build?", minHeight: 110) }
            else {
                ForEach(drafts.relaySteps.indices, id: \.self) { index in PromptBox(text: $drafts.relaySteps[index], placeholder: "Message \(index + 1)", minHeight: 56) }
                Button("Add a message", systemImage: "plus") { drafts.relaySteps.append("") }.buttonStyle(.borderless)
            }
            Button("Start") {
                if building { studio.startRelay(goal: drafts.relayGoal) }
                else { studio.startRelay(steps: drafts.relaySteps.filter { !$0.isEmpty }, goal: "Steps") }
            }
            .primaryAction().controlSize(.large)
            .disabled(building ? drafts.relayGoal.isEmpty : drafts.relaySteps.allSatisfy(\.isEmpty))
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
        default:
            Label(relay.kind == "build" ? "Every check passed" : "All messages are done", systemImage: "checkmark.seal.fill").font(.headline)
            HStack {
                if let id = relay.artifact { Button("Open in Lab") { studio.openArtifact(id) } }
                Button("Start another") { studio.relay = nil; drafts.relayGoal = ""; drafts.relaySteps = ["", ""] }
            }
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
