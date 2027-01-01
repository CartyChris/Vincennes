import SwiftUI

/// Everything that can answer besides Venice, and everything that can ask Vincennes.
struct EnginesView: View {
    @Environment(Studio.self) private var studio

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                Text("Models and tools on this Mac").font(.title3.weight(.semibold))
                Spacer()
                if studio.lookingForEngines { ProgressView().controlSize(.small) }
                Button("Look again", systemImage: "arrow.clockwise") { Task { await studio.findEngines() } }.disabled(studio.lookingForEngines)
            }.padding(.horizontal, 20).frame(height: 44)
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    Text("They stand beside Venice's models wherever you pick one, and they need no Venice key.").foregroundStyle(Theme.quiet)
                    ServersCard()
                    ToolsCard()
                    AppleCard()
                    OwnToolsCard()
                    GatewayCard()
                }.padding(.horizontal, 28).padding(.vertical, 22).frame(maxWidth: 820, alignment: .leading).frame(maxWidth: .infinity)
            }
        }
        .task { await studio.findEngines(quietly: true) }
    }
}

private struct Heading: View {
    var title: String
    var symbol: String
    var text: String
    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Label(title, systemImage: symbol).font(.headline)
            Text(text).font(.callout).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
        }
    }
}

private struct ServersCard: View {
    @Environment(Studio.self) private var studio
    @State private var adding = false
    @State private var name = ""
    @State private var url = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Heading(title: "Local model servers", symbol: "server.rack", text: "Ollama, LM Studio, llama.cpp, Jan, vLLM, KoboldCpp, GPT4All, MLX and Docker are found by themselves while they run.")
            ForEach(studio.engines.servers) { server in
                HStack(spacing: 10) {
                    StatusDot(status: server.running ? "done" : "stopped")
                    VStack(alignment: .leading, spacing: 2) {
                        Text(server.name)
                        Text(server.running ? "\(server.models == 1 ? "1 model" : "\(server.models) models") at \(server.url)" : "Not running at \(server.url)").font(.caption).foregroundStyle(Theme.quiet).textSelection(.enabled)
                    }
                    Spacer()
                    if server.own { Button("Remove", systemImage: "trash") { studio.removeServer(server.id) }.quietIcon("Remove this server") }
                }
            }
            if studio.engines.servers.isEmpty { Text("None is running now. Start one and look again.").font(.callout) }
            if adding {
                HStack {
                    TextField("Name", text: $name).frame(width: 150)
                    TextField("Address", text: $url, prompt: Text("http://localhost:1234")).onSubmit(add)
                    Button("Add") { add() }.disabled(url.isEmpty)
                    Button("Cancel") { adding = false }
                }.textFieldStyle(.roundedBorder)
                Text("On this Mac or your own network only.").font(.caption).foregroundStyle(Theme.quiet)
            } else {
                Button("Add a server", systemImage: "plus") { adding = true }.buttonStyle(.borderless)
            }
        }.frame(maxWidth: .infinity, alignment: .leading).card(padding: 16)
    }
    private func add() { studio.addServer(name: name, url: url) { adding = false; name = ""; url = "" } }
}

private struct ToolsCard: View {
    @Environment(Studio.self) private var studio
    @State private var code = ""
    @State private var confirming = false

    private var helper: HelperState { studio.engines.helper }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Heading(title: "Command-line tools", symbol: "terminal", text: "Claude Code, Codex, Gemini CLI, Qwen Code, GitHub Copilot, OpenCode, Goose and Grok can answer as models. Each uses your own account with it. Most can also work in a folder.")
            if helper.running, helper.linked {
                ForEach(helper.clis) { tool in
                    HStack(spacing: 10) {
                        StatusDot(status: "done")
                        VStack(alignment: .leading, spacing: 2) {
                            Text(tool.name)
                            Text([tool.version ?? "", tool.works == true ? "answers and works in folders" : "answers"].filter { !$0.isEmpty }.joined(separator: ", ")).font(.caption).foregroundStyle(Theme.quiet)
                        }
                        Spacer()
                    }
                }
                if helper.clis.isEmpty { Text("The helper is connected, but it found none of these tools.").font(.callout) }
                if helper.contained == false { Label("Commands are off, because this system can't contain them.", systemImage: "exclamationmark.triangle").font(.callout) }
                HStack {
                    Label("Helper connected", systemImage: "checkmark.circle.fill").font(.callout).foregroundStyle(Theme.quiet)
                    Spacer()
                    if !studio.isPractice { Button("Disconnect") { confirming = true }.buttonStyle(.bordered).controlSize(.small) }
                }
            } else {
                connect
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading).card(padding: 16)
        .confirmationDialog("Disconnect the helper?", isPresented: $confirming) { Button("Disconnect", role: .destructive) { studio.disconnectHelper() } } message: {
            Text("Command-line tools, folders and your own tools stop working here until you connect it again.")
        }
    }

    @ViewBuilder private var connect: some View {
        Text(helper.linked ? "The helper is connected but not running. Start it again in Terminal:" : "The app itself can't start other programs. A small helper can, once you start it. In Terminal, run:").font(.callout).fixedSize(horizontal: false, vertical: true)
        CopyLine(text: helper.linked ? HelperPath.run : HelperPath.install)
        if !helper.linked {
            Text("It starts at login from then on, and prints a code. Paste the code here.").font(.callout).fixedSize(horizontal: false, vertical: true)
            HStack {
                SecureField("Code", text: $code, prompt: Text("VCN1-…")).textFieldStyle(.roundedBorder).labelsHidden().onSubmit(link)
                Button("Connect") { link() }.primaryAction().disabled(code.isEmpty)
            }
        } else {
            HStack {
                Button("Look again") { Task { await studio.findEngines() } }
                Button("Use another code") { studio.disconnectHelper() }
            }
        }
        Text("The helper acts only on what you allow here: it runs the tools you pick, and asks through this app before a command or a change to a file. Commands run in Apple's sandbox, without the internet.").font(.caption).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
    }
    private func link() { studio.connectHelper(code) { code = "" } }
}

/// The program inside this app.
enum HelperPath {
    static var program: String { Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/vincennes").path }
    static var quoted: String { program.contains(where: { " '\"$&;()".contains($0) }) ? "'\(program.replacingOccurrences(of: "'", with: "'\\''"))'" : program }
    static var install: String { "\(quoted) helper install" }
    static var run: String { "\(quoted) helper" }
}

/// One line to copy, with its button.
struct CopyLine: View {
    var text: String
    var secret = false
    @State private var copied = false
    var body: some View {
        HStack(spacing: 8) {
            Text(secret ? String(repeating: "•", count: 24) : text).font(.system(size: 12, design: .monospaced)).lineLimit(3).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
            Button(copied ? "Copied" : "Copy") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(text, forType: .string)
                copied = true
                Task { try? await Task.sleep(nanoseconds: 1_500_000_000); copied = false }
            }.controlSize(.small)
        }
        .padding(.horizontal, 10).padding(.vertical, 8)
        .background(Color.primary.opacity(0.05), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    }
}

private struct AppleCard: View {
    @Environment(Studio.self) private var studio
    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Heading(title: "Apple's model", symbol: "apple.logo", text: "It comes with macOS 26 and later, runs on this Mac and suits short jobs.")
            Spacer()
            if studio.engines.apple.available { Label("Ready", systemImage: "checkmark.circle.fill").font(.callout) }
            else { Text(studio.engines.apple.reason ?? "Not available here").font(.callout).foregroundStyle(Theme.quiet).frame(maxWidth: 240, alignment: .trailing).multilineTextAlignment(.trailing) }
        }.frame(maxWidth: .infinity, alignment: .leading).card(padding: 16)
    }
}

private struct OwnToolsCard: View {
    @Environment(Studio.self) private var studio
    @State private var servers: [ToolServer]?
    @State private var looking = false
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Heading(title: "Your own tools (MCP)", symbol: "puzzlepiece.extension", text: "Any model here can use them, those without tool calls included. You are asked before each one is used.")
            if studio.engines.helper.running {
                ForEach(servers ?? []) { server in
                    HStack(spacing: 10) {
                        StatusDot(status: server.error == nil ? "done" : "failed")
                        VStack(alignment: .leading, spacing: 2) {
                            Text(server.name)
                            Text(server.error ?? (server.tools == 1 ? "1 tool" : "\(server.tools) tools")).font(.caption).foregroundStyle(Theme.quiet)
                        }
                    }
                }
                if servers?.isEmpty == true { Text("None yet. Take over the ones you use in Claude, or add your own, in Terminal:").font(.callout) }
                if servers?.isEmpty != false {
                    CopyLine(text: "\(HelperPath.quoted) tool import")
                    CopyLine(text: "\(HelperPath.quoted) tool add NAME -- COMMAND")
                }
                HStack { Button("Show my tools") { load() }.disabled(looking); if looking { ProgressView().controlSize(.small) } }
            } else {
                Text("This needs the helper, above.").font(.callout)
            }
        }.frame(maxWidth: .infinity, alignment: .leading).card(padding: 16)
    }
    private func load() {
        looking = true
        studio.act { bridge in
            defer { looking = false }
            servers = (try await bridge.callAsync("helper.mcp") as ToolServers).servers
        }
    }
}

private struct GatewayCard: View {
    @Environment(Studio.self) private var studio
    @State private var showing = "claude"

    private static let programs = [("claude", "Claude Code"), ("codex", "Codex"), ("gemini", "Gemini CLI"), ("address", "By address")]

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Toggle(isOn: Binding(get: { studio.gateway.on }, set: { studio.openGateway($0) })) {
                Heading(title: "Let other programs use Vincennes", symbol: "arrow.left.arrow.right", text: "Your other tools can then ask any model here, fuse and refine answers, and read your memory and documents. It answers on this Mac only, and your daily limit holds.")
            }.toggleStyle(.switch)
            if studio.gateway.on {
                Picker("Program", selection: $showing) { ForEach(Self.programs, id: \.0) { Text($0.1).tag($0.0) } }.segments()
                switch showing {
                case "claude": CopyLine(text: "claude mcp add --scope user vincennes -- \(HelperPath.quoted) mcp")
                case "codex": CopyLine(text: "codex mcp add vincennes -- \(HelperPath.quoted) mcp")
                case "gemini": CopyLine(text: "gemini mcp add --scope user vincennes \(HelperPath.quoted) mcp")
                default:
                    LabeledContent("OpenAI's shape") { CopyLine(text: studio.gateway.openaiUrl ?? "") }
                    LabeledContent("MCP") { CopyLine(text: studio.gateway.mcpUrl ?? "") }
                    LabeledContent("Key") { CopyLine(text: studio.gateway.token ?? "", secret: true) }
                    Text("Add +boost to a model's name to boost it.").font(.caption).foregroundStyle(Theme.quiet)
                    Button("Make a new key") { studio.act { bridge in studio.gateway = try await bridge.callAsync("gateway.renew") } }.controlSize(.small)
                }
                if showing != "address" {
                    Text(studio.engines.helper.running ? "Run this once in Terminal. It finds this app by itself." : "Run this once in Terminal. While the helper is off, it starts a Vincennes of its own, without this app's memory and documents.").font(.caption).foregroundStyle(Theme.quiet).fixedSize(horizontal: false, vertical: true)
                }
            }
        }.frame(maxWidth: .infinity, alignment: .leading).card(padding: 16)
    }
}
