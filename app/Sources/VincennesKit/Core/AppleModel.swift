import Foundation
#if canImport(FoundationModels)
import FoundationModels
#endif

/// The model that comes with macOS. Only Swift can reach it, so the core asks for it by event.
@MainActor
final class AppleModel {
    /// Small on purpose: the model holds about 4,000 tokens together with its answer.
    static let context = 4096

    /// For `apple.status`.
    var status: JSONValue {
        #if canImport(FoundationModels)
        if #available(macOS 26.0, *) {
            switch SystemLanguageModel.default.availability {
            case .available:
                return ["available": true, "context_tokens": .number(Double(Self.context))]
            case .unavailable(let reason):
                let why: String = switch reason {
                case .deviceNotEligible: "This Mac can't run it."
                case .appleIntelligenceNotEnabled: "Turn on Apple Intelligence in System Settings to use it."
                case .modelNotReady: "macOS is still downloading it."
                @unknown default: "macOS says that it isn't available now."
                }
                return ["available": false, "reason": .string(why)]
            }
        }
        #endif
        return ["available": false, "reason": "It needs macOS 26 or later."]
    }

    func answer(_ request: String, system: String, prompt: String, temperature: Double?, bridge: CoreBridge) {
        Task {
            var last: [String: JSONValue] = ["request": .string(request), "done": true]
            do { try await stream(request, system: system, prompt: prompt, temperature: temperature, bridge: bridge) }
            catch { last["error"] = .string(error.localizedDescription) }
            try? await bridge.run("apple.piece", .object(last))
        }
    }

    private struct Wanted: Decodable, Sendable { var wanted: Bool }

    private func stream(_ request: String, system: String, prompt: String, temperature: Double?, bridge: CoreBridge) async throws {
        #if canImport(FoundationModels)
        if #available(macOS 26.0, *) {
            let session = system.isEmpty ? LanguageModelSession() : LanguageModelSession(instructions: system)
            var sent = ""
            for try await part in session.streamResponse(to: prompt, options: GenerationOptions(temperature: temperature)) {
                // Each part holds the whole answer so far.
                let whole = part.content
                let fresh = whole.hasPrefix(sent) ? String(whole.dropFirst(sent.count)) : ""
                sent = whole
                if fresh.isEmpty { continue }
                let answer: Wanted = try await bridge.call("apple.piece", ["request": .string(request), "text": .string(fresh)])
                if !answer.wanted { return }
            }
            return
        }
        #endif
        throw CoreFailure(code: "model_not_found", message: "Apple's model needs macOS 26 or later.", hint: nil)
    }
}
