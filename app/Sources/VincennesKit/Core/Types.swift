import Foundation

// Mirrors docs/PROTOCOL.md. Keys arrive in snake_case and are converted by CoreBridge.decoder.

public struct AppInfo: Codable, Equatable, Sendable {
    public var version: String
    public var practice: Bool
    public var dataDir: String
}

public struct KeyStatus: Codable, Sendable { public var present: Bool }

public struct StudioSettings: Codable, Equatable, Sendable {
    public var defaultModel: String?
    public var buildModel: String?
    public var dailyLimitUsd: Double = 5
    public var runLimitUsd: Double = 1
    public var labNetwork: String = "none"
    public var clipboardWatch: Bool = true
    public var webSearchDefault: String = "off"
    public var includeVeniceSystemPrompt: Bool = false
    public var homeUrl: String = "https://venice.ai/"
    public var boost = Boost()
    public var criticModel: String?
    public var localServers: [LocalServer] = []
    public var gateway: Bool = false
}

/// What is added to a prompt so that a model answers it better.
public struct Boost: Codable, Equatable, Sendable {
    public var on = true
    public var standards = true
    public var autoSkills = true
    public var skills: [String] = []
    public var memory = true
    public var knowledge = true
    public var shelves: [String] = []

    var json: JSONValue {
        ["on": .bool(on), "standards": .bool(standards), "auto_skills": .bool(autoSkills), "skills": .array(skills.map { .string($0) }),
         "memory": .bool(memory), "knowledge": .bool(knowledge), "shelves": .array(shelves.map { .string($0) })]
    }
}

public struct LocalServer: Codable, Equatable, Hashable, Sendable { public var id: String; public var name: String; public var url: String }

public struct Spend: Codable, Equatable, Sendable {
    public var usd: Double = 0
    public var calls: Int = 0
    public var unpricedCalls: Int = 0
    public var limitUsd: Double = 0
}

public struct Model: Codable, Identifiable, Hashable, Sendable {
    public var id: String
    public var name: String
    public var kind: String
    public var contextTokens: Int?
    public var maxOutputTokens: Int?
    public var privacy: String?
    public var traits: [String]
    public var capabilities: [String]
    public var inputUsdPerM: Double?
    public var outputUsdPerM: Double?
    public var unitUsd: Double?
    public var voices: [String]
    public var durations: [String]
    public var aspectRatios: [String]
    public var resolutions: [String]
    public var beta: Bool
    public var offline: Bool
    /// `venice`, `local`, `cli` or `apple`.
    public var engine: String
    public var source: String?

    var isFree: Bool { engine != "venice" }
    var title: String { name.isEmpty ? id : name }
    var usesTools: Bool { capabilities.contains("supportsFunctionCalling") }
    var priceLine: String? {
        if engine == "cli" { return "Uses your own account with \(source ?? "this tool")" }
        if isFree { return "Runs on this Mac, for nothing" }
        if let input = inputUsdPerM, let output = outputUsdPerM {
            return "\(Format.usd(input)) in, \(Format.usd(output)) out per million tokens"
        }
        return unitUsd.map { "\(Format.usd($0)) each" }
    }
}

public struct ChatOptions: Codable, Equatable, Sendable {
    public var temperature: Double?
    public var maxOutputTokens: Int?
    public var reasoningEffort: String?
    public var webSearch: String = "off"
    public var characterSlug: String?
    public var boost = Boost(on: false)
    public var tools: [String]?
    public var folder: String?

    var json: JSONValue {
        var fields: [String: JSONValue] = ["web_search": .string(webSearch), "boost": boost.json]
        if let tools, !tools.isEmpty { fields["tools"] = .array(tools.map { .string($0) }) }
        if let folder { fields["folder"] = .string(folder) }
        if let temperature { fields["temperature"] = .number(temperature) }
        if let maxOutputTokens { fields["max_output_tokens"] = .number(Double(maxOutputTokens)) }
        if let reasoningEffort { fields["reasoning_effort"] = .string(reasoningEffort) }
        if let characterSlug { fields["character_slug"] = .string(characterSlug) }
        return .object(fields)
    }
}

public struct Citation: Codable, Hashable, Sendable { public var title: String; public var url: String }
public struct AttachmentInfo: Codable, Hashable, Sendable { public var name: String; public var mime: String; public var bytes: Int }
public struct TokenUsage: Codable, Hashable, Sendable { public var inputTokens: Int; public var outputTokens: Int; public var cachedTokens: Int? }

public struct Message: Codable, Identifiable, Sendable {
    public var id: String
    public var role: String
    public var text: String
    public var reasoning: String
    public var status: String
    public var error: CoreFailure?
    public var model: String?
    public var usage: TokenUsage?
    public var costUsd: Double?
    public var citations: [Citation]
    public var attachments: [AttachmentInfo]
    public var artifacts: [String]
    /// What a boost added for this answer.
    public var used: [Used]?
    /// The run that used tools for this answer.
    public var run: String?
    public var createdAt: String
}

public struct Used: Codable, Hashable, Sendable { public var kind: String; public var id: String; public var title: String }

public struct Chat: Codable, Identifiable, Sendable {
    public var id: String
    public var title: String
    public var model: String?
    public var system: String?
    public var options: ChatOptions
    public var pinned: Bool
    public var createdAt: String
    public var updatedAt: String
    public var messages: [Message]
}

public struct ChatSummary: Codable, Identifiable, Hashable, Sendable {
    public var id: String
    public var title: String
    public var model: String?
    public var pinned: Bool
    public var updatedAt: String
    public var preview: String
}

public struct SentPair: Codable, Sendable { public var user: Message; public var assistant: Message }

public struct RunStep: Codable, Identifiable, Sendable {
    public var id: String
    public var kind: String
    public var title: String
    public var text: String
    public var detail: String?
    public var status: String
}

public struct Lane: Codable, Identifiable, Sendable {
    public var id: String
    public var name: String
    public var model: String
    public var status: String
    public var steps: [RunStep]
}

public struct Approval: Codable, Identifiable, Sendable {
    public var id: String
    public var lane: String
    public var tool: String
    public var summary: String
    public var costUsd: Double?
    public var host: String?
    /// The whole command, change or arguments.
    public var detail: String?
    public var onceOnly: Bool?
    public var state: String
}

public struct RunUsage: Codable, Hashable, Sendable {
    public var inputTokens: Int
    public var outputTokens: Int
    public var costUsd: Double
    public var unpricedCalls: Int
}

public struct Run: Codable, Identifiable, Sendable {
    public var id: String
    public var spec: JSONValue
    public var title: String
    public var status: String
    public var reason: String?
    public var lanes: [Lane]
    public var result: String?
    public var artifact: String?
    public var usage: RunUsage
    public var approvals: [Approval]
    /// `person`, `chat` or `relay`.
    public var origin: String?
    public var createdAt: String
    public var updatedAt: String

    var type: String { spec["type"]?.string ?? "agent" }
    var isActive: Bool { status == "running" || status == "waiting" }
}

public struct RunSummary: Codable, Identifiable, Hashable, Sendable {
    public var id: String
    public var type: String
    public var title: String
    public var status: String
    public var updatedAt: String
}

public struct Check: Codable, Identifiable, Hashable, Sendable {
    public var id: String
    public var title: String
    public var status: String
    public var detail: String
    public var items: [String]
}

public struct Verdict: Codable, Hashable, Sendable {
    public var passed: Bool
    public var score: Int
    public var checks: [Check]
    public var testedAt: String

    var headline: String {
        let failed = checks.filter { $0.status == "fail" }.count
        if passed { return "Passed" }
        return failed == 1 ? "1 check failed" : "\(failed) checks failed"
    }

    /// The core reads its own shape back in `relay.tested`.
    var json: JSONValue {
        [
            "passed": .bool(passed), "score": .number(Double(score)), "tested_at": .string(testedAt),
            "checks": .array(checks.map {
                ["id": .string($0.id), "title": .string($0.title), "status": .string($0.status),
                 "detail": .string($0.detail), "items": .array($0.items.map { .string($0) })]
            }),
        ]
    }
}

public struct ArtifactVersion: Codable, Hashable, Sendable {
    public var number: Int
    public var note: String
    public var createdAt: String
    public var report: Verdict?
}

public struct Artifact: Codable, Identifiable, Hashable, Sendable {
    public var id: String
    public var title: String
    public var kind: String
    public var entry: String
    public var source: JSONValue
    public var versions: [ArtifactVersion]
    public var current: Int
    public var createdAt: String
    public var updatedAt: String

    var currentReport: Verdict? { versions.first { $0.number == current }?.report }
    public static func == (a: Artifact, b: Artifact) -> Bool { a.id == b.id && a.updatedAt == b.updatedAt && a.versions == b.versions && a.current == b.current }
    public func hash(into hasher: inout Hasher) { hasher.combine(id) }
}

public struct Sniff: Codable, Sendable { public var kind: String?; public var title: String?; public var lines: Int }
public struct FileDiff: Codable, Hashable, Sendable { public var path: String; public var unified: String }
public struct ExportedPage: Codable, Sendable { public var html: String; public var filename: String }
public struct PlainText: Codable, Sendable { public var text: String }

public struct LabOpening: Codable, Sendable {
    public var session: String
    public var url: String
    public var network: String
    public var cdnHosts: [String]
}
public struct LabScripts: Codable, Sendable { public var collector: String; public var tester: String }

public struct RelayStep: Codable, Hashable, Sendable { public var title: String; public var prompt: String; public var answer: String? }
public struct Relay: Codable, Identifiable, Sendable {
    public var id: String
    public var kind: String
    public var goal: String
    public var state: String
    public var step: Int
    public var steps: [RelayStep]
    public var artifact: String?
    public var round: Int
    public var tools: [String]?
    public var folder: String?
    public var run: String?
    public var check: AnswerCheck?

    var currentStep: RelayStep? { steps.indices.contains(step) ? steps[step] : nil }
}

public struct Finding: Codable, Hashable, Sendable { public var id: String; public var title: String; public var fix: String }
public struct Problem: Codable, Hashable, Sendable { public var what: String; public var fix: String }

/// What a check found in an answer, by rule or by another model.
public struct AnswerCheck: Codable, Hashable, Sendable {
    public var findings: [Finding]
    public var followUp: String?
    public var score: Int?
    public var modelName: String?
    public var problems: [Problem]?
}

public struct ComposedPrompt: Codable, Sendable { public var text: String; public var system: String; public var used: [Used]; public var tokens: Int }

public struct Skill: Codable, Identifiable, Hashable, Sendable {
    public var id: String
    public var title: String
    public var about: String
    public var body: String
    public var builtin: Bool
}

public struct Memory: Codable, Identifiable, Hashable, Sendable {
    public var id: String
    public var text: String
    public var always: Bool
    public var source: String
}

public struct ShelfFile: Codable, Hashable, Sendable { public var path: String; public var bytes: Int }
public struct Shelf: Codable, Identifiable, Hashable, Sendable { public var id: String; public var title: String; public var files: [ShelfFile] }

public struct EngineServer: Codable, Identifiable, Hashable, Sendable {
    public var id: String
    public var name: String
    public var url: String
    public var running: Bool
    public var models: Int
    public var own: Bool
}
public struct EngineTool: Codable, Identifiable, Hashable, Sendable {
    public var id: String
    public var name: String
    public var version: String?
    public var path: String?
    public var works: Bool?
}
public struct HelperState: Codable, Hashable, Sendable {
    public var linked = false
    public var running = false
    public var contained: Bool?
    public var clis: [EngineTool] = []
}
public struct AppleState: Codable, Hashable, Sendable { public var available = false; public var reason: String? }
public struct Engines: Codable, Sendable {
    public var servers: [EngineServer] = []
    public var helper = HelperState()
    public var apple = AppleState()
    public var models: [Model] = []
}
public struct GatewayState: Codable, Equatable, Sendable {
    public var on = false
    public var openaiUrl: String?
    public var mcpUrl: String?
    public var token: String?
}
public struct ToolServer: Codable, Hashable, Identifiable, Sendable { public var name: String; public var about: String; public var tools: Int; public var error: String?; public var id: String { name } }
public struct ToolServers: Codable, Sendable { public var servers: [ToolServer] }

public struct Asset: Codable, Identifiable, Hashable, Sendable {
    public var id: String
    public var kind: String
    public var path: String
    public var mime: String
    public var prompt: String
    public var model: String
    public var createdAt: String
    var url: URL { URL(fileURLWithPath: path) }
}

public struct Job: Codable, Identifiable, Sendable {
    public var id: String
    public var kind: String
    public var model: String
    public var prompt: String
    public var status: String
    public var etaS: Int?
    public var error: CoreFailure?
    public var asset: String?
}

public struct Prompt: Codable, Identifiable, Hashable, Sendable {
    public var id: String
    public var title: String
    public var body: String
    public var tags: [String]
    public var variables: [String]
    public var builtin: Bool
}
public struct FilledPrompt: Codable, Sendable { public var text: String; public var missing: [String] }
public struct SearchHit: Codable, Identifiable, Hashable, Sendable { public var type: String; public var id: String; public var title: String; public var snippet: String }
public struct Persona: Codable, Identifiable, Hashable, Sendable { public var slug: String; public var name: String; public var description: String; public var id: String { slug } }
public struct Quote: Codable, Sendable { public var usd: Double? }

public struct NavDecision: Codable, Equatable, Sendable {
    public var action: String
    public var trust: String
    public var host: String
}

enum Format {
    static func usd(_ value: Double) -> String {
        if value == 0 { return "$0" }
        if value < 0.01 { return "<$0.01" }
        return String(format: "$%.2f", value)
    }
    static func bytes(_ count: Int) -> String { ByteCountFormatter.string(fromByteCount: Int64(count), countStyle: .file) }
    private static let parser: ISO8601DateFormatter = {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return formatter
    }()
    private static let plain = ISO8601DateFormatter()
    static func when(_ text: String) -> String {
        guard let date = parser.date(from: text) ?? plain.date(from: text) else { return "" }
        if Calendar.current.isDateInToday(date) { return date.formatted(date: .omitted, time: .shortened) }
        return date.formatted(.dateTime.month(.abbreviated).day())
    }
}
