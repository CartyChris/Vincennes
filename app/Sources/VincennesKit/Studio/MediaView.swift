import AVKit
import SwiftUI
import UniformTypeIdentifiers

struct MediaView: View {
    @Environment(Studio.self) private var studio
    enum Tool: String, CaseIterable, Identifiable {
        case image = "Image", video = "Video", music = "Music", speech = "Speech", transcribe = "Transcribe"
        var id: String { rawValue }
        var modelKind: String { switch self { case .image: "image"; case .video: "video"; case .music: "music"; case .speech: "tts"; case .transcribe: "asr" } }
    }
    @State private var tool: Tool = .image
    @State private var selected: Asset?

    var body: some View {
        HSplitView {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    Picker("Make", selection: $tool) { ForEach(Tool.allCases) { Text($0.rawValue).tag($0) } }.segments()
                    if studio.hasKey { MediaForm(tool: tool, start: selected).id(tool) }
                    else {
                        Text("Media tools use Venice's API. Add your key to use them here, or use Studio on Venice's own site in the Venice tab.").foregroundStyle(Theme.quiet)
                        Button("Add API key") { studio.settingsOpen = true }.primaryAction()
                    }
                }.padding(16)
            }.frame(minWidth: 310, idealWidth: 350, maxWidth: 380)
            gallery.frame(minWidth: 420, maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func toggle(_ asset: Asset) { selected = selected?.id == asset.id ? nil : asset }

    private var gallery: some View {
        VStack(spacing: 0) {
            ForEach(studio.jobs.filter { $0.status != "done" }) { job in
                HStack(spacing: 10) {
                    StatusDot(status: job.status)
                    VStack(alignment: .leading) {
                        Text(job.prompt).lineLimit(1)
                        Text(job.error?.message ?? (job.etaS.map { "Venice says about \($0) seconds" } ?? "Venice is making this \(job.kind)")).font(.caption).foregroundStyle(Theme.quiet)
                    }
                    Spacer()
                    if job.status == "failed" { Button("Dismiss") { studio.act { bridge in try await bridge.run("job.forget", ["id": .string(job.id)]); studio.jobs = try await bridge.call("job.list") } } }
                }.padding(.horizontal, 16).padding(.vertical, 10)
                Divider()
            }
            if studio.assets.isEmpty {
                EmptyState(symbol: "photo.on.rectangle.angled", title: "Nothing made yet", text: "What you make here is saved on this Mac.") {}
            } else {
                ScrollView {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 180, maximum: 280), spacing: 12)], spacing: 12) {
                        ForEach(studio.assets) { asset in
                            // Not a button, because a button would keep the tile from being dragged out.
                            AssetTile(asset: asset, isSelected: selected?.id == asset.id)
                                .draggable(asset.url).help(asset.prompt)
                                .onTapGesture { toggle(asset) }
                                .focusable()
                                .onKeyPress(keys: [.space, .return]) { _ in toggle(asset); return .handled }
                                .accessibilityElement().accessibilityLabel("\(asset.kind): \(asset.prompt)")
                                .accessibilityAddTraits(selected?.id == asset.id ? [.isButton, .isSelected] : .isButton)
                                .accessibilityAction { toggle(asset) }
                        }
                    }.padding(16)
                }
                if let selected { AssetBar(asset: selected) { self.selected = nil }.id(selected.id) }
            }
        }
    }
}

private struct AssetTile: View {
    var asset: Asset
    var isSelected: Bool
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            picture
            Text(asset.prompt).font(.callout).lineLimit(1).foregroundStyle(Theme.quiet)
        }.contentShape(Rectangle())
    }
    private var picture: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 10, style: .continuous).fill(.quaternary)
            if asset.kind == "image", let image = NSImage(contentsOf: asset.url) { Image(nsImage: image).resizable().scaledToFill() }
            else {
                Image(systemName: asset.kind == "video" ? "film" : "waveform").font(.largeTitle).foregroundStyle(Theme.accent)
            }
        }
        .frame(height: 180).clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(isSelected ? Theme.accent : .clear, lineWidth: 3))
    }
}

private struct AssetBar: View {
    @Environment(Studio.self) private var studio
    var asset: Asset
    var close: () -> Void
    @State private var change = ""
    @State private var busy = false
    @State private var player: AVPlayer?
    @State private var doomed: Asset?
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Divider()
            HStack(alignment: .top, spacing: 14) {
                if asset.kind != "image" { VideoPlayer(player: player).frame(width: 260, height: 150).clipShape(RoundedRectangle(cornerRadius: 8)) }
                VStack(alignment: .leading, spacing: 8) {
                    Text(asset.prompt).lineLimit(3).textSelection(.enabled)
                    Text(studio.modelName(asset.model)).font(.caption).foregroundStyle(Theme.quiet)
                    if asset.kind == "image" {
                        HStack {
                            TextField("Describe a change", text: $change).textFieldStyle(.roundedBorder).frame(maxWidth: 320)
                            Button("Edit") { work("media.edit", ["prompt": .string(change)]) }.disabled(change.isEmpty)
                        }.disabled(busy)
                        HStack {
                            Button("Upscale 2x") { work("media.upscale", ["scale": 2]) }
                            Button("Remove background") { work("media.cutout", [:]) }
                            if busy { ProgressView().controlSize(.small) }
                        }.disabled(busy)
                        Text("Each of these is a paid API call.").font(.caption).foregroundStyle(Theme.quiet)
                    }
                }
                Spacer()
                Button("Show in Finder", systemImage: "folder") { NSWorkspace.shared.activateFileViewerSelecting([asset.url]) }.quietIcon("Show in Finder")
                Button("Delete", systemImage: "trash") { doomed = asset }.quietIcon("Delete")
                Button("Close", systemImage: "xmark", action: close).quietIcon("Close")
            }.padding(.horizontal, 16).padding(.bottom, 14)
        }
        .background(.bar)
        // Made once, so that playing goes on when something else on screen changes.
        .onAppear { if asset.kind != "image" { player = AVPlayer(url: asset.url) } }
        .onDisappear { player?.pause() }
        .confirmDelete($doomed, name: { String($0.prompt.prefix(60)) }) { delete($0) }
    }
    private func delete(_ asset: Asset) {
        studio.act { bridge in
            try await bridge.run("media.delete", ["id": .string(asset.id)])
            studio.assets = try await bridge.call("media.list")
            close()
        }
    }
    private func work(_ command: String, _ extra: [String: JSONValue]) {
        busy = true
        studio.act { bridge in
            defer { busy = false }
            var arguments = extra
            arguments["asset"] = .string(asset.id)
            let _: Asset = try await bridge.callAsync(command, .object(arguments))
            studio.assets = try await bridge.call("media.list")
            studio.spend = try await bridge.call("spend.today")
        }
    }
}

private struct MediaForm: View {
    @Environment(Studio.self) private var studio
    var tool: MediaView.Tool
    var start: Asset?
    @Environment(Drafts.self) private var drafts
    @State private var avoid = ""
    @State private var model: String?
    @State private var shape = ""
    @State private var length = ""
    @State private var quality = ""
    @State private var voice = ""
    @State private var count = 1
    @State private var safe = true
    @State private var useStart = false
    @State private var busy = false
    @State private var quote: Double?
    @State private var confirming = false
    @State private var picking = false
    @State private var transcript = ""

    private var prompt: String { drafts.media[tool.rawValue] ?? "" }
    private var typing: Binding<String> {
        let drafts = drafts, name = tool.rawValue
        return Binding(get: { drafts.media[name] ?? "" }, set: { drafts.media[name] = $0 })
    }
    private var chosen: Model? { studio.models.first { $0.id == model } ?? studio.models(tool.modelKind).first }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Picker("Model", selection: Binding(get: { chosen?.id ?? "" }, set: { model = $0; shape = ""; length = ""; quality = ""; voice = "" })) {
                ForEach(studio.models(tool.modelKind)) { Text($0.title).tag($0.id) }
            }
            Text(chosen?.priceLine ?? "A paid API call. No price is listed for this model.").font(.caption).foregroundStyle(Theme.quiet)
            switch tool {
            case .image:
                PromptBox(text: typing, placeholder: "Describe the image", minHeight: 110)
                TextField("Leave out", text: $avoid, prompt: Text("Things to leave out")).textFieldStyle(.roundedBorder)
                choice("Shape", chosen?.aspectRatios ?? [], $shape)
                Stepper("\(count) \(count == 1 ? "image" : "images")", value: $count, in: 1...4)
                Toggle("Blur adult content", isOn: $safe)
                go("Make \(count == 1 ? "image" : "images")") { try await makeImage($0) }
            case .video:
                PromptBox(text: typing, placeholder: "Describe the shot", minHeight: 110)
                choice("Length", chosen?.durations ?? [], $length)
                choice("Shape", chosen?.aspectRatios ?? [], $shape)
                choice("Quality", chosen?.resolutions ?? [], $quality)
                if let start, start.kind == "image" { Toggle("Start from the selected image", isOn: $useStart) }
                go("Get the price") { try await askPrice($0) }
            case .music:
                PromptBox(text: typing, placeholder: "Describe the music", minHeight: 110)
                TextField("Length in seconds", text: $length).textFieldStyle(.roundedBorder)
                go("Get the price") { try await askPrice($0) }
            case .speech:
                PromptBox(text: typing, placeholder: "Text to say", minHeight: 140)
                choice("Voice", chosen?.voices ?? [], $voice)
                go("Make speech") { try await speak($0) }
            case .transcribe:
                Button("Choose a recording…") { picking = true }.disabled(busy || chosen == nil)
                if !transcript.isEmpty { ScrollView { Text(transcript).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading) }.frame(maxHeight: 360).card() }
            }
            if busy { HStack { ProgressView().controlSize(.small); Text("Waiting for Venice").foregroundStyle(Theme.quiet) } }
        }
        .fileImporter(isPresented: $picking, allowedContentTypes: [.audio, .movie]) { if case .success(let url) = $0 { transcribe(url) } }
        .alert("Make this for \(quote.map(Format.usd) ?? "")?", isPresented: $confirming) {
            Button("Make it") { run { try await queue($0) } }
            Button("Cancel", role: .cancel) {}
        } message: { Text("Venice charges your API balance when it starts.") }
    }

    @ViewBuilder private func choice(_ title: String, _ options: [String], _ selection: Binding<String>) -> some View {
        if !options.isEmpty { Picker(title, selection: selection) { Text("Model's choice").tag(""); ForEach(options, id: \.self) { Text($0).tag($0) } } }
    }
    private func go(_ title: String, _ work: @escaping @MainActor (CoreBridge) async throws -> Void) -> some View {
        Button { run(work) } label: { Text(title).frame(maxWidth: .infinity) }.primaryAction().controlSize(.large).disabled(busy || prompt.isEmpty || chosen == nil)
    }
    private func run(_ work: @escaping @MainActor (CoreBridge) async throws -> Void) {
        busy = true
        studio.act { bridge in
            defer { busy = false }
            try await work(bridge)
            studio.spend = try await bridge.call("spend.today")
        }
    }

    private func makeImage(_ bridge: CoreBridge) async throws {
        var arguments: [String: JSONValue] = ["prompt": .string(prompt), "model": .string(chosen?.id ?? ""), "variants": .number(Double(count)), "safe_mode": .bool(safe)]
        if !avoid.isEmpty { arguments["negative_prompt"] = .string(avoid) }
        if !shape.isEmpty { arguments["aspect_ratio"] = .string(shape) }
        let _: [Asset] = try await bridge.callAsync("media.image", .object(arguments))
        studio.assets = try await bridge.call("media.list")
    }
    private func jobArguments() -> [String: JSONValue] {
        var arguments: [String: JSONValue] = ["prompt": .string(prompt), "model": .string(chosen?.id ?? "")]
        let duration = length.isEmpty ? (chosen?.durations.first ?? "") : length
        if !duration.isEmpty { arguments["duration"] = .string(duration) }
        if !shape.isEmpty { arguments["aspect_ratio"] = .string(shape) }
        if !quality.isEmpty { arguments["resolution"] = .string(quality) }
        if useStart, let start { arguments["asset"] = .string(start.id) }
        return arguments
    }
    private func askPrice(_ bridge: CoreBridge) async throws {
        var arguments = jobArguments()
        arguments["kind"] = .string(tool == .video ? "video" : "music")
        arguments["prompt"] = nil
        arguments["asset"] = nil
        quote = (try await bridge.callAsync("media.quote", .object(arguments)) as Quote).usd
        if quote == nil { studio.say("Venice didn't give a price for this, so it wasn't started.", hint: "Try another model or length.", isError: true) } else { confirming = true }
    }
    private func queue(_ bridge: CoreBridge) async throws {
        var arguments = jobArguments()
        arguments["confirmed_usd"] = .optional(quote)
        let _: Job = try await bridge.callAsync(tool == .video ? "media.video" : "media.music", .object(arguments))
        studio.jobs = try await bridge.call("job.list")
    }
    private func speak(_ bridge: CoreBridge) async throws {
        var arguments: [String: JSONValue] = ["text": .string(prompt), "model": .string(chosen?.id ?? "")]
        if !voice.isEmpty { arguments["voice"] = .string(voice) }
        let _: Asset = try await bridge.callAsync("media.speech", .object(arguments))
        studio.assets = try await bridge.call("media.list")
    }
    private func transcribe(_ url: URL) {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size <= 64_000_000, let data = try? Data(contentsOf: url) else { return studio.say("Recordings can be up to 64 MB.", isError: true) }
        let file = OutgoingFile(name: url.lastPathComponent, mime: UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "audio/mpeg", data: data)
        run { bridge in
            guard case .object(var arguments) = file.json else { return }
            arguments["model"] = .string(chosen?.id ?? "")
            transcript = (try await bridge.callAsync("media.transcribe", .object(arguments)) as PlainText).text
        }
    }
}
