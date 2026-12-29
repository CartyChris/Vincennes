import SwiftUI

/// The studio, laid over Venice's site.
struct StudioPanel: View {
    @Environment(Studio.self) private var studio
    var body: some View {
        @Bindable var studio = studio
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Picker("Panel", selection: $studio.panelTab) { ForEach(PanelTab.allCases) { Text($0.title).tag($0) } }
                    .pickerStyle(.segmented).labelsHidden()
                Button(studio.panelDocked ? "Float over the site" : "Dock beside the site", systemImage: studio.panelDocked ? "rectangle.on.rectangle" : "sidebar.trailing") {
                    withAnimation(.snappy) { studio.panelDocked.toggle() }
                }
                Button("Hide panel", systemImage: "xmark") { withAnimation(.snappy) { studio.panelOpen = false } }
            }
            .labelStyle(.iconOnly).buttonStyle(.borderless).padding(12)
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
                    .buttonStyle(.borderedProminent).controlSize(.large).keyboardShortcut(.return, modifiers: .command)
                    .disabled(studio.draft.isEmpty)
                Text("Goes in the message box you last clicked. You press Send, on your Venice account and plan.")
                    .font(.caption).foregroundStyle(.secondary)
                Divider()
                Button { runWithAPI() } label: { Label("Send through the API instead", systemImage: "bolt.horizontal") }.disabled(studio.draft.isEmpty)
                Text("Opens a chat in Vincennes. It uses your API key and Venice bills it separately.").font(.caption).foregroundStyle(.secondary)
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
    @State private var goal = ""
    @State private var steps = ["", ""]
    @State private var building = true

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if let relay = studio.relay { active(relay) } else { setup }
            }.padding(14)
        }
    }

    private var setup: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Work through a job in your own Venice chat").font(.headline)
            Text("Vincennes writes each message, tests the code that comes back, and writes the fix. You press Send and Copy, because Venice asks that people use its site themselves.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            Picker("Job", selection: $building) { Text("Build and test").tag(true); Text("List of steps").tag(false) }.pickerStyle(.segmented).labelsHidden()
            if building { PromptBox(text: $goal, placeholder: "What should Venice build?", minHeight: 110) }
            else {
                ForEach(steps.indices, id: \.self) { index in PromptBox(text: $steps[index], placeholder: "Message \(index + 1)", minHeight: 56) }
                Button("Add a message", systemImage: "plus") { steps.append("") }.buttonStyle(.borderless)
            }
            Button("Start") {
                if building { studio.startRelay(goal: goal) }
                else { studio.startRelay(steps: steps.filter { !$0.isEmpty }, goal: "Steps") }
            }
            .buttonStyle(.borderedProminent).controlSize(.large)
            .disabled(building ? goal.isEmpty : steps.allSatisfy(\.isEmpty))
        }
    }

    @ViewBuilder private func active(_ relay: Relay) -> some View {
        HStack {
            Text(relay.goal).font(.headline).lineLimit(3)
            Spacer()
            Button("End", role: .destructive) { studio.endRelay() }.buttonStyle(.borderless)
        }
        ForEach(Array(relay.steps.enumerated()), id: \.offset) { index, step in
            HStack(alignment: .top, spacing: 10) {
                StatusDot(status: index < relay.step || relay.state == "done" ? "done" : index == relay.step ? "waiting" : "idle")
                Text(step.title).fontWeight(index == relay.step && relay.state != "done" ? .semibold : .regular)
            }
        }
        Divider()
        switch relay.state {
        case "ready":
            if let step = relay.currentStep {
                ScrollView { Text(step.prompt).font(.callout).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading) }.frame(maxHeight: 200).card(padding: 10)
            }
            Text("Click Venice's message box first.").font(.callout).foregroundStyle(.secondary)
            Button { studio.pasteRelayStep() } label: { Label("Paste this message", systemImage: "arrow.left.to.line").frame(maxWidth: .infinity) }
                .buttonStyle(.borderedProminent).controlSize(.large)
        case "waiting_copy":
            Label("Press Send in Venice. When it has answered, copy \(relay.kind == "build" ? "the code" : "the answer").", systemImage: "doc.on.doc")
                .fixedSize(horizontal: false, vertical: true)
            Text("Vincennes offers to pick the copy up at the bottom of the window.").font(.callout).foregroundStyle(.secondary)
            HStack {
                Button("Use what's on the clipboard") { if let text = NSPasteboard.general.string(forType: .string) { studio.captureForRelay(text) } }
                Button("Paste again") { studio.pasteRelayStep() }
            }
        case "testing":
            HStack { ProgressView().controlSize(.small); Text("Testing what Venice wrote") }
        default:
            Label(relay.kind == "build" ? "Every check passed" : "All messages are done", systemImage: "checkmark.seal.fill").foregroundStyle(Theme.good).font(.headline)
            HStack {
                if let id = relay.artifact { Button("Open in Lab") { studio.openArtifact(id) } }
                Button("Start another") { studio.relay = nil }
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
                    Button("Open full Lab", systemImage: "arrow.up.left.and.arrow.down.right") { studio.section = .lab }.labelStyle(.iconOnly).buttonStyle(.borderless)
                }.padding(12)
                LabPreview(artifact: artifact, version: artifact.current, width: nil).id("\(artifact.id)-\(artifact.current)").frame(minHeight: 220)
                Divider()
                ScrollView { VerdictView(artifact: artifact, version: artifact.current).padding(12) }.frame(maxHeight: 260)
            }
        } else {
            EmptyState(symbol: "testtube.2", title: "Nothing in the Lab yet", text: "Copy code from Venice's answer and press Test in Lab, or paste some here.") {
                Button("Paste code") {
                    if let text = NSPasteboard.general.string(forType: .string) { studio.labFromText(text, source: ["type": "manual"], inPanel: true) }
                }
            }
        }
    }
}
