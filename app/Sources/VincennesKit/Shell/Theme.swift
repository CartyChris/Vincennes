import AppKit
import SwiftUI

/// Vincennes looks like a Mac app first. One accent, a lamp-lit amber, marks what the studio adds;
/// everything else uses system colours, so light, dark and increased contrast all work.
enum Theme {
    static let accent = Color(nsColor: NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            ? NSColor(srgbRed: 0.98, green: 0.72, blue: 0.33, alpha: 1)
            : NSColor(srgbRed: 0.62, green: 0.35, blue: 0.01, alpha: 1)
    })
    /// Fill behind white button text and selected rows: the same deep amber in light and dark, so white stays readable.
    static let prominent = Color(nsColor: NSColor(srgbRed: 0.62, green: 0.35, blue: 0.01, alpha: 1))
    /// Supporting text. The system's secondary colour is under 4.5:1 on white.
    static let quiet = Color(nsColor: NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? NSColor(white: 1, alpha: 0.68) : NSColor(white: 0, alpha: 0.64)
    })
    static let badText = Color(nsColor: NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            ? NSColor(srgbRed: 1, green: 0.55, blue: 0.5, alpha: 1)
            : NSColor(srgbRed: 0.74, green: 0.1, blue: 0.08, alpha: 1)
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
            self.background(Color(nsColor: .windowBackgroundColor).opacity(0.82), in: shape)
                .glassEffect(.regular, in: shape)
                .overlay(shape.strokeBorder(Theme.hairline).allowsHitTesting(false))
                .shadow(color: .black.opacity(0.18), radius: 18, y: 8)
        } else {
            self.background(.regularMaterial, in: shape)
                .overlay(shape.strokeBorder(Theme.hairline).allowsHitTesting(false))
                .shadow(color: .black.opacity(0.22), radius: 18, y: 8)
        }
    }

    /// The one main action on a screen.
    func primaryAction() -> some View { buttonStyle(.borderedProminent).tint(Theme.prominent) }

    /// A row of choices, filled like the main action in light and dark.
    func segments() -> some View { pickerStyle(.segmented).labelsHidden().tint(Theme.prominent) }

    /// Small print in a list row. It keeps the row's own colour, which turns white when the row is selected.
    func rowDetail() -> some View { font(.caption).opacity(0.8) }

    /// Tall enough for a title and its small print. New rows otherwise start at one line and get cut off.
    func twoLineRows() -> some View { environment(\.defaultMinListRowHeight, 45) }

    /// An icon that stays quiet until the pointer is over it. The button's title is its spoken label.
    func quietIcon(_ help: String) -> some View { buttonStyle(QuietIconStyle()).help(help) }

    /// Asks before something is deleted for good.
    func confirmDelete<T>(_ item: Binding<T?>, name: (T) -> String, delete: @escaping @MainActor (T) -> Void) -> some View {
        confirmationDialog(
            item.wrappedValue.map { "Delete “\(name($0))”?" } ?? "",
            isPresented: Binding(get: { item.wrappedValue != nil }, set: { if !$0 { item.wrappedValue = nil } }),
            presenting: item.wrappedValue
        ) { value in
            Button("Delete", role: .destructive) { delete(value) }
        } message: { _ in Text("You can't undo this.") }
    }

    func card(padding: CGFloat = 14) -> some View {
        let shape = RoundedRectangle(cornerRadius: Theme.radius, style: .continuous)
        return self.padding(padding)
            .background(Theme.card, in: shape)
            .overlay(shape.strokeBorder(Theme.hairline.opacity(0.7)))
    }
}

struct QuietIconStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { Face(configuration: configuration) }

    struct Face: View {
        let configuration: ButtonStyleConfiguration
        @State private var hovering = false
        @Environment(\.isEnabled) private var isEnabled
        private var fill: Double {
            if configuration.isPressed { return 0.14 }
            return hovering && isEnabled ? 0.08 : 0
        }
        var body: some View {
            configuration.label
                .labelStyle(.iconOnly)
                .foregroundStyle(hovering && isEnabled ? Color.primary : Theme.quiet)
                .frame(width: 26, height: 26)
                .background(Color.primary.opacity(fill), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                .contentShape(Rectangle())
                .opacity(isEnabled ? 1 : 0.4)
                .onHover { hovering = $0 }
        }
    }
}

/// Drawn here, because the system's bar loses its track and its colour in dark mode.
struct SpendBar: View {
    var part: Double
    var body: some View {
        Capsule().fill(Color.primary.opacity(0.14)).frame(height: 5)
            .overlay(alignment: .leading) {
                GeometryReader { box in
                    Capsule().fill(Theme.accent).frame(width: part > 0 ? max(5, box.size.width * CGFloat(min(part, 1))) : 0)
                }
            }
            .accessibilityElement()
            .accessibilityLabel("API spending today")
            .accessibilityValue("\(Int(min(max(part, 0), 1) * 100)) percent of the daily limit")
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
            Text(text).foregroundStyle(Theme.quiet).multilineTextAlignment(.center).frame(maxWidth: 420)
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
    private static let groups: [(Set<String>, String)] = [(["venice"], "Venice"), (["local", "apple"], "On this Mac"), (["cli"], "Your command-line tools")]

    var body: some View {
        let list = studio.models(kind).filter { !toolsOnly || $0.usesTools }
        Picker(title, selection: $selection) {
            Text(none).tag(String?.none)
            let groups = Self.groups.map { group in (title: group.1, models: list.filter { group.0.contains($0.engine) }) }.filter { !$0.models.isEmpty }
            ForEach(groups, id: \.title) { group in
                // One group needs no heading.
                Section(groups.count > 1 ? group.title : "") { ForEach(group.models) { model in Text(model.title).tag(String?.some(model.id)) } }
            }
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
    var monospaced = false
    /// Takes all the height it is offered instead of growing with the text.
    var fills = false
    @FocusState private var focused: Bool
    var body: some View {
        ZStack(alignment: .topLeading) {
            // Sets the height. A text editor doesn't report the height of its own text.
            Text(String(text.prefix(4000)) + " ").padding(.horizontal, 5).frame(maxWidth: .infinity, alignment: .leading).hidden().accessibilityHidden(true)
            if text.isEmpty {
                Text(placeholder).foregroundStyle(Theme.quiet).padding(.horizontal, 5).allowsHitTesting(false).accessibilityHidden(true)
            }
            TextEditor(text: $text).scrollContentBackground(.hidden).scrollIndicators(text.count > 300 ? .automatic : .never)
                .focused($focused).accessibilityLabel(placeholder)
        }
        .font(monospaced ? Font.system(size: 12, design: .monospaced) : Font.body)
        .padding(8)
        .frame(minHeight: minHeight, maxHeight: maxHeight)
        .fixedSize(horizontal: false, vertical: !fills)
        .background(Color(nsColor: .textBackgroundColor).opacity(0.7), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(focused ? Theme.accent.opacity(0.7) : Theme.hairline))
    }
}
