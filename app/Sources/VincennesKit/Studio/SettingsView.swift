import SwiftUI

struct SettingsView: View {
    @Environment(Studio.self) private var studio
    @Environment(\.dismiss) private var dismiss
    @State private var key = ""
    @State private var saving = false
    @State private var confirmForget = false

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("Settings").font(.title2.bold())
                Spacer()
                // While a key is being typed, Return saves it instead of closing.
                Button("Done") { dismiss() }.primaryAction().keyboardShortcut(key.isEmpty ? KeyboardShortcut.defaultAction : KeyboardShortcut.cancelAction)
            }.padding(20)
            Form {
                Section("Venice API") {
                    if studio.hasKey {
                        LabeledContent("Key") { HStack { Label(studio.isPractice ? "Made up for practice" : "Saved in your Keychain", systemImage: "key.fill"); Button("Remove") { studio.removeKey() } } }
                    } else {
                        SecureField("Key", text: $key, prompt: Text("Paste your key"))
                        HStack {
                            Button("Save key") { save() }.disabled(key.isEmpty || saving).keyboardShortcut(key.isEmpty ? nil : KeyboardShortcut.defaultAction)
                            Button("Get a key on Venice") { openKeyPage() }
                            if saving { ProgressView().controlSize(.small) }
                        }
                    }
                    Text("Chats and runs with Venice's models and the media tools use the API, and Venice bills it to your API balance. The Venice tab uses your account and plan as usual, with no key.")
                        .font(.callout).foregroundStyle(Theme.quiet)
                }
                Section("Models") {
                    ModelMenu(title: "Chats", none: "Choose for me", selection: setting(\.defaultModel, "default_model"))
                    ModelMenu(title: "Build and test", none: "Same as chats", selection: setting(\.buildModel, "build_model"))
                    ModelMenu(title: "Checks and critiques", none: "A free one, if there is one", selection: setting(\.criticModel, "critic_model"))
                    Button("Refresh the model list") { Task { await studio.refreshModels() } }
                }
                Section("Boost") {
                    Toggle("Boost new chats and prompts for the site", isOn: boost(\.on))
                    Group {
                        Toggle("How to answer well", isOn: boost(\.standards))
                        Toggle("Choose skills that fit", isOn: boost(\.autoSkills))
                        Toggle("What Vincennes remembers", isOn: boost(\.memory))
                        Toggle("My documents", isOn: boost(\.knowledge))
                    }.disabled(!studio.settings.boost.on)
                    Text("A boost adds these to a prompt when they fit. What is added goes to the model you ask, and shows under its answer.").font(.callout).foregroundStyle(Theme.quiet)
                }
                Section("This Mac") {
                    Button("Local models, command-line tools and other programs…") { dismiss(); studio.section = .engines }
                }
                Section("Spending") {
                    Stepper("Stop for the day at \(Format.usd(studio.settings.dailyLimitUsd))", value: number(\.dailyLimitUsd, "daily_limit_usd"), in: 0...500, step: 1)
                    Stepper("Stop a run at \(Format.usd(studio.settings.runLimitUsd))", value: number(\.runLimitUsd, "run_limit_usd"), in: 0.25...50, step: 0.25)
                    LabeledContent("Today", value: "\(Format.usd(studio.spend.usd)) over \(studio.spend.calls) calls\(studio.spend.unpricedCalls > 0 ? ", \(studio.spend.unpricedCalls) with no known price" : "")")
                    Text("Counted on this Mac from Venice's listed prices. Your balance on Venice is the exact figure.").font(.callout).foregroundStyle(Theme.quiet)
                }
                Section("Artifact Lab") {
                    Toggle("Allow code, styles and fonts from public CDNs", isOn: Binding(get: { studio.settings.labNetwork == "cdn" }, set: { studio.change(["lab_network": $0 ? "cdn" : "none"]) }))
                    Toggle("Look at what I copy from Venice, and offer to test code or fix faults", isOn: Binding(get: { studio.settings.clipboardWatch }, set: { studio.change(["clipboard_watch": .bool($0)]) }))
                }
                Section("Venice site") {
                    Text("Vincennes runs no code of its own in Venice's pages and never sends a message for you there. Venice's terms ask that people use its site themselves.").font(.callout).foregroundStyle(Theme.quiet)
                    Button("Sign out and clear Venice's data from this app", role: .destructive) { confirmForget = true }
                }
                Section { Text("Vincennes \(studio.info?.version ?? Site.version) is an independent app. Venice.ai doesn't make, endorse or support it.").font(.callout).foregroundStyle(Theme.quiet) }
            }.formStyle(.grouped)
        }
        .frame(width: 600, height: 560)
        // The window's own notices would be hidden behind this sheet.
        .overlay(alignment: .top) { NoticeView().animation(.snappy, value: studio.notice) }
        .confirmationDialog("Sign out of Venice in Vincennes?", isPresented: $confirmForget) {
            Button("Sign out and clear", role: .destructive) { Task { await studio.site.forgetEverything(); studio.say("Signed out of Venice in this app.") } }
        } message: { Text("Venice keeps some chats only in the browser. Any that exist only in this app are deleted for good.") }
    }

    private func save() {
        saving = true
        Task {
            if await studio.saveKey(key) { key = "" }
            saving = false
        }
    }
    private func openKeyPage() {
        dismiss()
        studio.section = .site
        studio.site.open(URL(string: "https://venice.ai/settings/api"))
    }
    private func setting(_ path: KeyPath<StudioSettings, String?>, _ name: String) -> Binding<String?> {
        Binding(get: { studio.settings[keyPath: path] }, set: { studio.change(.object([name: .optional($0)])) })
    }
    private func boost(_ path: WritableKeyPath<Boost, Bool>) -> Binding<Bool> {
        Binding(get: { studio.settings.boost[keyPath: path] }, set: { value in
            var changed = studio.settings.boost
            changed[keyPath: path] = value
            studio.change(["boost": changed.json])
        })
    }
    private func number(_ path: KeyPath<StudioSettings, Double>, _ name: String) -> Binding<Double> {
        Binding(get: { studio.settings[keyPath: path] }, set: { studio.change(.object([name: .number($0)])) })
    }
}
