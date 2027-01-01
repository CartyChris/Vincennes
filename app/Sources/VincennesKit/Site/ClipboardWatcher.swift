import AppKit
import Observation

/// Notices code the person copies from Venice's page and offers to test it, or a fault in words they copy.
///
/// It looks only while Vincennes is in front with the site focused, only at new copies, and
/// keeps nothing until the person presses the button.
@MainActor @Observable
final class ClipboardWatcher {
    struct Offer: Equatable {
        var text: String
        var kind: String?
        var title: String?
        var lines: Int
        /// What is certainly wrong in an answer that isn't code.
        var finding: String?
    }

    var offer: Offer?

    @ObservationIgnored private var seen = NSPasteboard.general.changeCount
    @ObservationIgnored private var timer: Timer?
    @ObservationIgnored var isWatching: () -> Bool = { false }
    /// Decides whether a copied text is worth offering.
    @ObservationIgnored var judge: (String) -> Offer? = { _ in nil }

    func start() {
        guard timer == nil else { return }
        seen = NSPasteboard.general.changeCount
        timer = Timer.scheduledTimer(withTimeInterval: 0.4, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.look() }
        }
    }

    func look() {
        let count = NSPasteboard.general.changeCount
        guard count != seen else { return }
        seen = count
        // A copy made elsewhere, or a password manager's, is none of our business.
        guard isWatching(), let types = NSPasteboard.general.types,
              !types.contains(where: { $0.rawValue == "org.nspasteboard.ConcealedType" }),
              let text = NSPasteboard.general.string(forType: .string), text.utf8.count <= 512 * 1024 else { return }
        offer = judge(text)
    }

    /// For text Vincennes itself puts on the clipboard.
    func ignoreNext(_ change: () -> Void) {
        change()
        seen = NSPasteboard.general.changeCount
        offer = nil
    }
}
