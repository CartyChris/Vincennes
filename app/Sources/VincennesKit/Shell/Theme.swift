import AppKit
import SwiftUI

/// Vincennes looks like a Mac app first. One accent, a lamp-lit amber, marks what the studio adds;
/// everything else uses system colours, so light, dark and increased contrast all work.
enum Theme {
    static let accent = Color(nsColor: NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            ? NSColor(srgbRed: 0.98, green: 0.72, blue: 0.33, alpha: 1)
            : NSColor(srgbRed: 0.66, green: 0.38, blue: 0.02, alpha: 1)
    })
    static let good = Color(nsColor: .systemGreen)
    static let bad = Color(nsColor: .systemRed)
    static let warn = Color(nsColor: .systemOrange)
    static let hairline = Color(nsColor: .separatorColor)
    static let card = Color(nsColor: .controlBackgroundColor)
    static let radius: CGFloat = 12
}

extension View {
    /// Floating surfaces over the site: glass where macOS has it, material elsewhere.
    @ViewBuilder
    func floatingSurface(radius: CGFloat = 18) -> some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        if #available(macOS 26.0, *) {
            self.background(Color(nsColor: .windowBackgroundColor).opacity(0.55), in: shape)
                .glassEffect(.regular, in: shape)
                .shadow(color: .black.opacity(0.18), radius: 18, y: 8)
        } else {
            self.background(.regularMaterial, in: shape)
                .overlay(shape.strokeBorder(Theme.hairline))
                .shadow(color: .black.opacity(0.22), radius: 18, y: 8)
        }
    }

    func card(padding: CGFloat = 14) -> some View {
        let shape = RoundedRectangle(cornerRadius: Theme.radius, style: .continuous)
        return self.padding(padding)
            .background(Theme.card, in: shape)
            .overlay(shape.strokeBorder(Theme.hairline.opacity(0.7)))
    }
}

struct StatusDot: View {
    var status: String
    var body: some View {
        Group {
            switch status {
            case "running", "streaming", "working", "queued": ProgressView().controlSize(.mini)
            case "done", "pass", "approved": Image(systemName: "checkmark.circle.fill").foregroundStyle(Theme.good)
            case "failed", "fail", "denied": Image(systemName: "xmark.circle.fill").foregroundStyle(Theme.bad)
            case "waiting", "open": Image(systemName: "hand.raised.circle.fill").foregroundStyle(Theme.accent)
            case "warn": Image(systemName: "exclamationmark.circle.fill").foregroundStyle(Theme.warn)
            case "stopped", "skip": Image(systemName: "minus.circle.fill").foregroundStyle(.secondary)
            default: Image(systemName: "circle").foregroundStyle(.secondary)
            }
        }
        .frame(width: 16, height: 16)
        .accessibilityLabel(Self.words[status] ?? status)
    }
    static let words = [
        "running": "Working", "streaming": "Writing", "working": "Working", "queued": "In line", "done": "Done", "pass": "Passed",
        "failed": "Failed", "fail": "Failed", "waiting": "Needs you", "open": "Needs you", "warn": "Warning", "stopped": "Stopped", "skip": "Not checked",
    ]
}

struct EmptyState<Actions: View>: View {
    var symbol: String
    var title: String
    var text: String
    @ViewBuilder var actions: Actions
    var body: some View {
        VStack(spacing: 12) {
            Image(systemName: symbol).font(.system(size: 34, weight: .light)).foregroundStyle(Theme.accent).accessibilityHidden(true)
            Text(title).font(.title2.weight(.semibold))
            Text(text).foregroundStyle(.secondary).multilineTextAlignment(.center).frame(maxWidth: 420)
            HStack { actions }.padding(.top, 4)
        }
        .padding(32)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

struct ModelMenu: View {
    @Environment(Studio.self) private var studio
    var kind = "text"
    var title = "Model"
    var none = "Default model"
    @Binding var selection: String?
    var toolsOnly = false

    var body: some View {
        let list = studio.models(kind).filter { !toolsOnly || $0.usesTools }
        Picker(title, selection: $selection) {
            Text(none).tag(String?.none)
            ForEach(list) { model in Text(model.title).tag(String?.some(model.id)) }
            if let selection, !list.contains(where: { $0.id == selection }) {
                Text(studio.modelName(selection)).tag(String?.some(selection))
            }
        }
        .help(studio.models.first { $0.id == selection }?.priceLine ?? "Choose a model")
    }
}

/// Text box that grows with what is typed. Return adds a line; the caller binds ⌘Return.
struct PromptBox: View {
    @Binding var text: String
    var placeholder: String
    var minHeight: CGFloat = 72
    var maxHeight: CGFloat = 260
    @FocusState private var focused: Bool
    var body: some View {
        ZStack(alignment: .topLeading) {
            if text.isEmpty {
                Text(placeholder).foregroundStyle(.tertiary).padding(.horizontal, 5).padding(.vertical, 1).allowsHitTesting(false)
            }
            TextEditor(text: $text).scrollContentBackground(.hidden).focused($focused).accessibilityLabel(placeholder)
        }
        .font(.body)
        .padding(8)
        .frame(minHeight: minHeight, maxHeight: maxHeight)
        .fixedSize(horizontal: false, vertical: true)
        .background(Color(nsColor: .textBackgroundColor).opacity(0.7), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(focused ? Theme.accent.opacity(0.7) : Theme.hairline))
    }
}
