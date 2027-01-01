import AppKit
import Observation
import SwiftUI

public enum Place: String, CaseIterable, Identifiable, Sendable {
    case site, chats, runs, lab, media, library, engines
    public var id: String { rawValue }
    var title: String {
        switch self {
        case .site: "Venice"
        case .chats: "Chats"
        case .runs: "Orchestrate"
        case .lab: "Artifact Lab"
        case .media: "Media"
        case .library: "Prompts and skills"
        case .engines: "Engines"
        }
    }
    var symbol: String {
        switch self {
        case .site: "globe"
        case .chats: "bubble.left.and.bubble.right"
        case .runs: "point.3.connected.trianglepath.dotted"
        case .lab: "testtube.2"
        case .media: "photo.on.rectangle.angled"
        case .library: "text.book.closed"
        case .engines: "cpu"
        }
    }
    var shortcut: KeyEquivalent { KeyEquivalent(Character(String((Self.allCases.firstIndex(of: self) ?? 0) + 1))) }
}

/// Text that another app handed over through the Services menu.
struct HandedText: Equatable {
    enum Use { case ask, check }
    var use: Use
    var text: String
}

/// What a relay on the site is for.
enum RelayJob: String { case answer, build, steps }

public enum PanelTab: String, CaseIterable, Identifiable, Sendable {
    case compose, relay, check, lab
    public var id: String { rawValue }
    var title: String {
        switch self {
        case .compose: "Compose"
        case .relay: "Relay"
        case .check: "Check"
        case .lab: "Lab"
        }
    }
}

struct Notice: Identifiable, Equatable {
    var id = UUID()
    var text: String
    var hint: String?
    var isError = false
}

struct UnsavedPrompt: Equatable {
    var id: String?
    var title: String
    var text: String
}

/// State shared by every window part. All changes happen on the main thread.
@MainActor @Observable
public final class Studio {
    public let bridge: CoreBridge?
    let site: SiteController
    let clipboard = ClipboardWatcher()

    var info: AppInfo?
    var settings = StudioSettings()
    var hasKey = false
    var spend = Spend()
    var models: [Model] = []

    public var section: Place = .site
    var panelOpen = true
    /// Beside the page, so that nothing on the site is covered. Otherwise the panel floats over it.
    var panelDocked = true
    var panelTab: PanelTab = .compose
    var paletteOpen = false
    var settingsOpen = false
    var notice: Notice?

    var draft = ""

    var chats: [ChatSummary] = []
    var chat: Chat?
    var runs: [RunSummary] = []
    var run: Run?
    var newRunOpen = false
    var artifacts: [Artifact] = []
    var artifact: Artifact?
    var testing: Set<String> = []
    var relay: Relay?
    /// Code typed in the Lab and not saved yet, by artifact.
    var unsavedCode: [String: [String: String]] = [:]
    /// A prompt being written, kept while the person looks elsewhere.
    var unsavedPrompt: UnsavedPrompt?
    var assets: [Asset] = []
    var jobs: [Job] = []
    var prompts: [Prompt] = []

    var engines = Engines()
    var lookingForEngines = false
    var gateway = GatewayState()
    var skills: [Skill] = []
    var memories: [Memory] = []
    var shelves: [Shelf] = []
    /// Runs that belong to a chat or a relay, by id. They are shown where they were started.
    var sideRuns: [String: Run] = [:]
    var relayJob = RelayJob.answer
    var handed: HandedText?
    /// `prompts`, `skills`, `memory`, `documents` or `characters`.
    var librarySection = "prompts"
    /// Settings for a chat that doesn't exist yet.
    var nextOptions: ChatOptions?
    private let apple = AppleModel()

    private(set) var scripts: LabScripts?
    private var noticeTask: Task<Void, Never>?
    /// Counts what the person opened, so that a slow answer can't replace a newer choice.
    private var opened = 0

    public var isPractice: Bool { info?.practice ?? false }
    /// Something can answer: Venice with a key, or a model on this Mac.
    var canAsk: Bool { hasKey || models.contains { $0.isFree && $0.kind == "text" } }

    public init(bridge: CoreBridge?, practice: Bool = false) {
        self.bridge = bridge
        self.site = SiteController(store: practice ? .temporary : .persistent, decide: SitePolicy(bridge: bridge).decide)
        site.practicePage = practice ? PracticeSite.html : nil
        site.onNotice = { [weak self] text, hint in self?.say(text, hint: hint) }
        site.onOpenInLab = { [weak self] url in self?.importFile(url) }
        bridge?.onEvent = { [weak self] name, data in self?.handle(name, data) }
    }

    public func start() async {
        guard let bridge else {
            say(CoreFailure.unavailable.message, hint: CoreFailure.unavailable.hint, isError: true)
            return
        }
        do {
            info = try await bridge.call("app.info")
            settings = try await bridge.call("settings.get")
            scripts = try await bridge.call("lab.scripts")
            hasKey = (try await bridge.call("key.status") as KeyStatus).present
            try await reloadLists()
        } catch { fail(error) }
        if let home = URL(string: settings.homeUrl) { site.home = home }
        // A relay that was testing when the app quit picks up where it was.
        if let relay, relay.state == "testing", let made = artifacts.first(where: { $0.id == relay.artifact }) { test(made) }
        await findEngines(quietly: true)
        if hasKey { await refreshModels(quietly: true) }
    }

    func reloadLists() async throws {
        guard let bridge else { return }
        models = try await bridge.call("models.list")
        chats = try await bridge.call("chat.list")
        runs = try await bridge.call("run.list")
        artifacts = try await bridge.call("artifact.list")
        assets = try await bridge.call("media.list")
        jobs = try await bridge.call("job.list")
        prompts = try await bridge.call("prompt.list")
        spend = try await bridge.call("spend.today")
        skills = try await bridge.call("skill.list")
        memories = try await bridge.call("memory.list")
        shelves = try await bridge.call("shelf.list")
        gateway = try await bridge.call("gateway.status")
        let relays: [Relay] = try await bridge.call("relay.list")
        relay = relays.first { $0.state != "done" }
    }

    // MARK: Messages to the person

    func say(_ text: String, hint: String? = nil, isError: Bool = false) {
        notice = Notice(text: text, hint: hint, isError: isError)
        noticeTask?.cancel()
        let seconds: UInt64 = isError ? 9 : 5
        noticeTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: seconds * 1_000_000_000)
            if !Task.isCancelled { self?.notice = nil }
        }
    }

    func fail(_ error: Error) {
        if error is CancellationError { return }
        if let failure = error as? CoreFailure {
            if failure.code == "cancelled" { return }
            say(failure.message, hint: failure.hint, isError: true)
            if failure.code == "no_key" { settingsOpen = true }
        } else {
            say(error.localizedDescription, isError: true)
        }
    }

    /// Runs work for a button and shows any failure.
    func act(_ work: @escaping @MainActor (CoreBridge) async throws -> Void) {
        guard let bridge else { return fail(CoreFailure.unavailable) }
        Task { do { try await work(bridge) } catch { fail(error) } }
    }

    // MARK: Events

    private struct ChatDelta: Decodable { var chat: String; var message: String; var text: String?; var reasoning: String? }
    private struct ChatChange: Decodable { var chat: String; var message: Message }
    private struct RunChange: Decodable { var run: Run }
    private struct RunDelta: Decodable { var run: String; var lane: String; var step: String; var text: String }
    private struct LabRequest: Decodable { var request: String; var artifact: String; var version: Int }
    private struct JobChange: Decodable { var job: Job }
    private struct RelayChange: Decodable { var relay: Relay }
    private struct AppleRequest: Decodable { var request: String; var system: String; var prompt: String; var temperature: Double? }

    private func handle(_ name: String, _ data: Data) {
        let decoder = CoreBridge.decoder
        switch name {
        case "chat.delta":
            guard let delta = try? decoder.decode(ChatDelta.self, from: data), chat?.id == delta.chat,
                  let index = chat?.messages.lastIndex(where: { $0.id == delta.message }) else { return }
            if let text = delta.text { chat?.messages[index].text += text }
            if let reasoning = delta.reasoning { chat?.messages[index].reasoning += reasoning }
        case "chat.message":
            guard let change = try? decoder.decode(ChatChange.self, from: data) else { return }
            if chat?.id == change.chat, let index = chat?.messages.lastIndex(where: { $0.id == change.message.id }) {
                chat?.messages[index] = change.message
            }
            if change.message.status != "streaming" { refreshAfterSpending(artifacts: !change.message.artifacts.isEmpty) }
        case "run.updated":
            guard let change = try? decoder.decode(RunChange.self, from: data) else { return }
            if run?.id == change.run.id { run = change.run }
            if change.run.origin == "chat" || change.run.origin == "relay" { sideRuns[change.run.id] = change.run }
            if !change.run.isActive { refreshAfterSpending(artifacts: true) }
            if let index = runs.firstIndex(where: { $0.id == change.run.id }) { runs[index].status = change.run.status }
        case "run.delta":
            guard let delta = try? decoder.decode(RunDelta.self, from: data), run?.id == delta.run,
                  let lane = run?.lanes.firstIndex(where: { $0.id == delta.lane }),
                  let step = run?.lanes[lane].steps.lastIndex(where: { $0.id == delta.step }) else { return }
            run?.lanes[lane].steps[step].text += delta.text
        case "relay.updated":
            guard let change = try? decoder.decode(RelayChange.self, from: data), relay?.id == change.relay.id else { return }
            relay = change.relay
        case "apple.request":
            guard let request = try? decoder.decode(AppleRequest.self, from: data), let bridge else { return }
            apple.answer(request.request, system: request.system, prompt: request.prompt, temperature: request.temperature, bridge: bridge)
        case "lab.request":
            guard let request = try? decoder.decode(LabRequest.self, from: data) else { return }
            answerLab(request.request, artifact: request.artifact, version: request.version)
        case "job.updated":
            guard let change = try? decoder.decode(JobChange.self, from: data) else { return }
            if let index = jobs.firstIndex(where: { $0.id == change.job.id }) { jobs[index] = change.job } else { jobs.insert(change.job, at: 0) }
            if change.job.status == "done" { refreshAfterSpending(artifacts: false, media: true) }
        default: break
        }
    }

    private func refreshAfterSpending(artifacts alsoArtifacts: Bool, media: Bool = false) {
        guard let bridge else { return }
        Task {
            spend = (try? await bridge.call("spend.today")) ?? spend
            chats = (try? await bridge.call("chat.list")) ?? chats
            runs = (try? await bridge.call("run.list")) ?? runs
            if alsoArtifacts { await reloadArtifacts() }
            if media { assets = (try? await bridge.call("media.list")) ?? assets }
        }
    }

    // MARK: Models and key

    /// Without a key, only the models that answer without one. Venice's would be picked first and then refuse.
    func models(_ kind: String) -> [Model] {
        let all = models.filter { $0.kind == kind && !$0.offline }
        let free = hasKey ? [] : all.filter(\.isFree)
        return free.isEmpty ? all : free
    }
    func modelName(_ id: String?) -> String {
        guard let id else { return "Default model" }
        return models.first { $0.id == id }?.title ?? id
    }

    func refreshModels(quietly: Bool = false) async {
        guard let bridge else { return }
        do { models = try await bridge.callAsync("models.refresh") }
        catch { if !quietly { fail(error) } }
    }

    func saveKey(_ key: String) async -> Bool {
        guard let bridge else { return false }
        do {
            hasKey = (try await bridge.call("key.set", ["key": .string(key)]) as KeyStatus).present
            await refreshModels()
            return hasKey
        } catch { fail(error); return false }
    }

    func removeKey() {
        act { bridge in self.hasKey = (try await bridge.call("key.clear") as KeyStatus).present }
    }

    func change(_ setting: JSONValue) {
        act { bridge in self.settings = try await bridge.call("settings.set", setting) }
    }

    // MARK: Engines

    /// Looks for model servers, command-line tools and Apple's own model.
    func findEngines(quietly: Bool = false) async {
        guard let bridge, !lookingForEngines else { return }
        lookingForEngines = true
        defer { lookingForEngines = false }
        do {
            // Practice mode shows stand-ins only, so that it looks the same on every Mac.
            if !isPractice { try await bridge.run("apple.status", apple.status) }
            take(try await bridge.callAsync("engines.refresh"))
            gateway = try await bridge.call("gateway.status")
        } catch { if !quietly { fail(error) } }
    }

    private func take(_ found: Engines) {
        engines = found
        models = found.models
    }

    func addServer(name: String, url: String, onDone: @escaping @MainActor () -> Void) {
        act { bridge in
            self.settings = try await bridge.call("engines.add_server", ["name": .string(name), "url": .string(url)])
            onDone()
            await self.findEngines()
        }
    }

    func removeServer(_ id: String) {
        act { bridge in
            self.settings = try await bridge.call("engines.remove_server", ["id": .string(id)])
            await self.findEngines()
        }
    }

    func connectHelper(_ code: String, onDone: @escaping @MainActor () -> Void) {
        act { bridge in
            self.take(try await bridge.callAsync("helper.link", ["code": .string(code)]))
            onDone()
            self.say("The helper is connected.")
        }
    }

    func disconnectHelper() {
        act { bridge in
            try await bridge.run("helper.unlink")
            await self.findEngines()
        }
    }

    func openGateway(_ on: Bool) {
        act { bridge in
            self.settings = try await bridge.call("settings.set", ["gateway": .bool(on)])
            // The port opens a moment later.
            for _ in 0..<40 {
                self.gateway = try await bridge.call("gateway.status")
                if self.gateway.on == on { break }
                try await Task.sleep(nanoseconds: 50_000_000)
            }
        }
    }

    // MARK: Boosts

    /// The boost for new chats and for the site, as a menu changes it.
    var defaultBoost: Binding<Boost> {
        Binding(get: { self.settings.boost }, set: { self.settings.boost = $0; self.change(["boost": $0.json]) })
    }

    /// A prompt with everything the boost adds, for the person's own Venice chat.
    func composed(_ text: String) async throws -> ComposedPrompt {
        guard let bridge else { throw CoreFailure.unavailable }
        return try await bridge.call("boost.compose", ["text": .string(text), "boost": settings.boost.json])
    }

    func remember(_ text: String, always: Bool = false, id: String? = nil) {
        act { bridge in
            var arguments: [String: JSONValue] = ["text": .string(text), "always": .bool(always)]
            if let id { arguments["id"] = .string(id) }
            let _: Memory = try await bridge.call("memory.save", .object(arguments))
            self.memories = try await bridge.call("memory.list")
        }
    }

    func forget(_ memory: Memory) {
        act { bridge in
            try await bridge.run("memory.delete", ["id": .string(memory.id)])
            self.memories = try await bridge.call("memory.list")
        }
    }

    /// The run behind an answer, fetched when it isn't known yet.
    func loadSideRun(_ id: String) {
        guard sideRuns[id] == nil else { return }
        act { bridge in self.sideRuns[id] = try await bridge.call("run.get", ["id": .string(id)]) }
    }

    /// Asks for the folder of one project. Only its path is used: the helper does the work there.
    func chooseFolder() -> String? {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.prompt = "Use this folder"
        panel.message = "The model you picked can read this folder, and what it reads goes to that model. It asks you before it changes a file or runs a command."
        return panel.runModal() == .OK ? panel.url?.path : nil
    }

    // MARK: Chats

    func openChat(_ id: String) {
        section = .chats
        opened += 1
        let mine = opened
        act { bridge in
            let found: Chat = try await bridge.call("chat.get", ["id": .string(id)])
            if mine == self.opened { self.chat = found }
        }
    }

    func newChat(system: String? = nil, model: String? = nil, persona: Persona? = nil) {
        section = .chats
        act { bridge in
            var arguments: [String: JSONValue] = [:]
            if let system { arguments["system"] = .string(system) }
            if let model { arguments["model"] = .string(model) }
            if let persona {
                arguments["title"] = .string(persona.name)
                arguments["options"] = ChatOptions(webSearch: "off", characterSlug: persona.slug, boost: Boost(on: false)).json
            }
            self.chat = try await bridge.call("chat.create", .object(arguments))
            self.chats = try await bridge.call("chat.list")
        }
    }

    /// Sends to the API. Returns false when nothing was sent, so the text stays in the box.
    func send(_ text: String, attachments: [OutgoingFile] = []) async -> Bool {
        guard let bridge else { fail(CoreFailure.unavailable); return false }
        do {
            if chat == nil {
                let arguments: JSONValue = if let nextOptions { ["options": nextOptions.json] } else { [:] }
                chat = try await bridge.call("chat.create", arguments)
            }
            guard let id = chat?.id else { return false }
            let pair: SentPair = try await bridge.call("chat.send", [
                "id": .string(id), "text": .string(text), "attachments": .array(attachments.map(\.json)),
            ])
            guard chat?.id == id else { return true }
            // Deltas may already have arrived for a message that isn't in the list yet, so read back.
            chat?.messages.append(contentsOf: [pair.user, pair.assistant])
            let fresh: Chat = try await bridge.call("chat.get", ["id": .string(id)])
            if chat?.id == id { chat = fresh }
            chats = try await bridge.call("chat.list")
            return true
        } catch { fail(error); return false }
    }

    func updateChat(_ fields: [String: JSONValue]) {
        guard let id = chat?.id else { return }
        act { bridge in
            var arguments = fields
            arguments["id"] = .string(id)
            let updated: Chat = try await bridge.call("chat.update", .object(arguments))
            if self.chat?.id == id { self.chat = updated }
            self.chats = try await bridge.call("chat.list")
        }
    }

    func deleteChat(_ id: String) {
        act { bridge in
            try await bridge.run("chat.delete", ["id": .string(id)])
            if self.chat?.id == id { self.chat = nil }
            self.chats = try await bridge.call("chat.list")
        }
    }

    // MARK: Runs

    func startRun(_ spec: JSONValue, onStart: @escaping @MainActor () -> Void = {}) {
        act { bridge in
            let started: Run = try await bridge.call("run.start", ["spec": spec])
            self.run = started
            self.section = .runs
            self.newRunOpen = false
            onStart()
            self.runs = try await bridge.call("run.list")
        }
    }

    func openRun(_ id: String) {
        section = .runs
        newRunOpen = false
        opened += 1
        let mine = opened
        act { bridge in
            let found: Run = try await bridge.call("run.get", ["id": .string(id)])
            if mine == self.opened { self.run = found }
        }
    }

    func decide(_ approval: Approval, _ decision: String, run: String) {
        act { bridge in
            try await bridge.run("run.approve", ["run": .string(run), "approval": .string(approval.id), "decision": .string(decision)])
        }
    }

    // MARK: Artifacts and the Lab

    func reloadArtifacts() async {
        guard let bridge else { return }
        artifacts = (try? await bridge.call("artifact.list")) ?? artifacts
        if let id = artifact?.id, let fresh = artifacts.first(where: { $0.id == id }), fresh != artifact { artifact = fresh }
    }

    func openArtifact(_ id: String, inPanel: Bool = false) {
        opened += 1
        let mine = opened
        act { bridge in
            let found: Artifact = try await bridge.call("artifact.get", ["id": .string(id)])
            guard mine == self.opened else { return }
            self.artifact = found
            if inPanel { self.panelTab = .lab; self.panelOpen = true } else { self.section = .lab }
        }
    }

    /// Turns copied or pasted text into artifacts and opens the first one.
    func labFromText(_ text: String, source: JSONValue, inPanel: Bool) {
        act { bridge in
            let made: [Artifact] = try await bridge.call("artifact.from_text", ["text": .string(text), "source": source])
            guard let first = made.first else {
                self.say("There's no code in that text that the Lab can run.", hint: "The Lab runs HTML, React, SVG, Markdown, JavaScript, CSS and JSON.")
                return
            }
            await self.reloadArtifacts()
            self.artifact = first
            if inPanel { self.panelTab = .lab; self.panelOpen = true } else { self.section = .lab }
            self.test(first)
        }
    }

    func importFile(_ url: URL) {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size <= 512 * 1024,
              let text = try? String(contentsOf: url, encoding: .utf8) else {
            return say("The Lab opens text files up to 512 KB.", isError: true)
        }
        let name = url.lastPathComponent
        act { bridge in
            let made: Artifact = try await bridge.call("artifact.create", [
                "title": .string(url.deletingPathExtension().lastPathComponent),
                "files": .object([name: .string(text)]), "entry": .string(name),
                "source": ["type": "file", "name": .string(name)],
            ])
            await self.reloadArtifacts()
            self.artifact = made
            self.section = .lab
            self.test(made)
        }
    }

    func test(_ artifact: Artifact, version: Int? = nil) {
        guard !testing.contains(artifact.id) else { return }
        testing.insert(artifact.id)
        let number = version ?? artifact.current
        act { _ in
            let outcome: Result<Verdict, Error>
            do { outcome = .success(try await self.verdict(for: artifact.id, version: number)) } catch { outcome = .failure(error) }
            self.testing.remove(artifact.id)
            await self.reloadArtifacts()
            await self.advanceRelay(artifact: artifact.id, version: number, verdict: try outcome.get())
        }
    }

    private func verdict(for id: String, version: Int) async throws -> Verdict {
        guard let bridge, let scripts else { throw CoreFailure.unavailable }
        let opening: LabOpening = try await bridge.call("lab.open", ["artifact": .string(id), "version": .number(Double(version))])
        defer { act { try await $0.run("lab.close", ["session": .string(opening.session)]) } }
        let raw = await LabTester.run(opening: opening, scripts: scripts, bridge: bridge)
        return try await bridge.call("lab.report", ["session": .string(opening.session), "raw": raw])
    }

    private func answerLab(_ request: String, artifact: String, version: Int) {
        act { bridge in
            guard let scripts = self.scripts else {
                try? await bridge.run("lab.answer", ["request": .string(request), "error": "the Lab isn't ready"])
                return
            }
            // The run may have been stopped meanwhile. Then nobody waits for the answer, and that's fine.
            do {
                let opening: LabOpening = try await bridge.call("lab.open", ["artifact": .string(artifact), "version": .number(Double(version))])
                let raw = await LabTester.run(opening: opening, scripts: scripts, bridge: bridge)
                try? await bridge.run("lab.answer", ["request": .string(request), "raw": raw])
                try? await bridge.run("lab.close", ["session": .string(opening.session)])
            } catch {
                try? await bridge.run("lab.answer", ["request": .string(request), "error": .string(error.localizedDescription)])
            }
            await self.reloadArtifacts()
        }
    }

    func saveArtifact(_ files: [String: String], note: String) {
        guard let id = artifact?.id else { return }
        act { bridge in
            let saved: Artifact = try await bridge.call("artifact.save", [
                "id": .string(id), "files": .object(files.mapValues { .string($0) }), "note": .string(note),
            ])
            self.artifact = saved
            await self.reloadArtifacts()
            self.test(saved)
        }
    }

    func repairPrompt(_ artifact: Artifact) async throws -> String {
        guard let bridge else { throw CoreFailure.unavailable }
        return (try await bridge.call("lab.repair_prompt", ["artifact": .string(artifact.id)]) as PlainText).text
    }

    /// Puts the repair prompt in the composer for the person's own Venice chat.
    func repairOnSite(_ artifact: Artifact) {
        act { _ in
            self.draft = try await self.repairPrompt(artifact)
            self.section = .site
            self.panelTab = .compose
            self.panelOpen = true
        }
    }

    func repairWithAPI(_ artifact: Artifact) {
        guard let model = settings.buildModel ?? settings.defaultModel ?? models("text").first?.id else {
            return fail(CoreFailure(code: "no_key", message: "Add a Venice API key to repair automatically.", hint: nil))
        }
        startRun(["type": "build", "goal": .string("Repair \(artifact.title) so that every Lab check passes. Keep what it does and how it looks."),
                  "model": .string(model), "artifact": .string(artifact.id)])
    }

    // MARK: Guided relay

    func startRelay(goal: String) {
        act { bridge in self.relay = try await bridge.call("relay.start", ["kind": "build", "goal": .string(goal)]) }
    }

    func startRelay(steps: [String], goal: String) {
        let list = steps.enumerated().map { index, text in JSONValue.object(["title": .string("Step \(index + 1)"), "prompt": .string(text)]) }
        act { bridge in self.relay = try await bridge.call("relay.start", ["kind": "steps", "goal": .string(goal), "steps": .array(list)]) }
    }

    /// One question for the person's own Venice chat, with a boost and with tools that run on this Mac.
    func startRelay(question: String, tools: [String], folder: String?) {
        act { bridge in
            self.relay = try await bridge.call("relay.start", [
                "kind": "agent", "goal": .string(question), "boost": self.settings.boost.json,
                "tools": .array(tools.map { .string($0) }), "folder": .optional(folder),
            ])
            if let id = self.relay?.id, self.relay?.state == "working" { self.relay = try await bridge.call("relay.get", ["id": .string(id)]) }
        }
    }

    func followUp(_ text: String) {
        guard let relay else { return }
        act { bridge in self.relay = try await bridge.call("relay.again", ["id": .string(relay.id), "prompt": .string(text)]) }
    }

    func pasteRelayStep() {
        guard let relay, let step = relay.currentStep, paste(step.prompt) else { return }
        act { bridge in self.relay = try await bridge.call("relay.sent", ["id": .string(relay.id)]) }
    }

    func captureForRelay(_ text: String) {
        guard let relay else { return }
        act { bridge in
            let next: Relay = try await bridge.call("relay.capture", ["id": .string(relay.id), "text": .string(text)])
            self.relay = next
            self.panelTab = .relay
            // Its tools may have ended while this answer was on its way.
            if next.state == "working" { self.relay = try await bridge.call("relay.get", ["id": .string(next.id)]) }
            if next.state == "testing", let id = next.artifact {
                let made: Artifact = try await bridge.call("artifact.get", ["id": .string(id)])
                self.artifact = made
                await self.reloadArtifacts()
                self.test(made)
            } else if next.state != "done", relay.kind == "build", next.state == relay.state {
                self.say("That copy had no code to test.", hint: "Copy the whole code block from Venice's answer.")
            }
        }
    }

    private func advanceRelay(artifact: String, version: Int, verdict: Verdict) async {
        guard let bridge, let relay, relay.state == "testing", relay.artifact == artifact else { return }
        // Venice's newer answer may have arrived while an older version was being tested.
        if let fresh = artifacts.first(where: { $0.id == artifact }), fresh.current != version { return test(fresh) }
        do {
            self.relay = try await bridge.call("relay.tested", ["id": .string(relay.id), "verdict": verdict.json])
        } catch { fail(error) }
    }

    func endRelay() {
        guard let relay else { return }
        self.relay = nil
        act { try await $0.run("relay.delete", ["id": .string(relay.id)]) }
    }

    // MARK: The site

    /// Types into whatever field the person last clicked on Venice's page. Never sends.
    @discardableResult
    func paste(_ text: String) -> Bool {
        section = .site
        var pasted = false
        clipboard.ignoreNext { pasted = site.paste(text) }
        guard pasted else {
            say("Open Venice in this tab first.", hint: "Vincennes only pastes into Venice's own site.", isError: true)
            return false
        }
        say("Pasted. Check it, then press Send in Venice.", hint: "Nothing there? Click Venice's message box and press ⌘V: the text is on your clipboard.")
        return true
    }
}

public struct OutgoingFile: Identifiable, Sendable {
    public var id = UUID()
    public var name: String
    public var mime: String
    public var data: Data
    var json: JSONValue { ["name": .string(name), "mime": .string(mime), "data_base64": .string(data.base64EncodedString())] }
}
