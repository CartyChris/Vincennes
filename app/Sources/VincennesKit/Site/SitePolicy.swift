import Foundation

/// Asks the core where an address may open. If the core didn't start, a smaller rule keeps the
/// Venice site usable by itself.
struct SitePolicy: Sendable {
    let bridge: CoreBridge?

    func decide(_ url: URL, _ kind: String) -> NavDecision {
        if let bridge, let answer: NavDecision = try? bridge.callNow("nav.decide", ["url": .string(url.absoluteString), "kind": .string(kind)]) {
            return answer
        }
        return Self.fallback(url, kind)
    }

    static func fallback(_ url: URL, _ kind: String) -> NavDecision {
        let host = (url.host(percentEncoded: true) ?? "").lowercased()
        let scheme = url.scheme?.lowercased() ?? ""
        if url.absoluteString == "about:blank" || url.absoluteString == "about:srcdoc" { return NavDecision(action: "allow", trust: "none", host: "") }
        if ["blob", "data"].contains(scheme), kind == "frame" || kind == "download" { return NavDecision(action: "allow", trust: "none", host: "") }
        guard scheme == "https", url.user == nil, !host.isEmpty else { return NavDecision(action: "block", trust: "none", host: host) }
        let venice = host == "venice.ai" || host.hasSuffix(".venice.ai")
        if venice { return NavDecision(action: "allow", trust: "venice", host: host) }
        return NavDecision(action: kind == "popup" ? "external" : "allow", trust: "other", host: host)
    }
}
