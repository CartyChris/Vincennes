import AppKit
import SwiftUI

/// Model answers as native text. Nothing here loads from the network: a remote image is shown as
/// a link, because fetching it would tell its server what was said.
struct MarkdownText: View {
    var text: String
    var onCode: ((String, String) -> Void)?

    enum Block: Equatable {
        case heading(Int, String), paragraph(String), item(Int, String, String), quote(String), code(String, String), rule, table([[String]])
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(Self.parse(text).enumerated()), id: \.offset) { _, block in view(for: block) }
        }
        .textSelection(.enabled)
        .environment(\.openURL, OpenURLAction { url in
            guard url.scheme == "https" else { return .discarded }
            NSWorkspace.shared.open(url)
            return .handled
        })
    }

    @ViewBuilder private func view(for block: Block) -> some View {
        switch block {
        case .heading(let level, let text): inline(text).font(level <= 1 ? .title2.bold() : level == 2 ? .title3.bold() : .headline).padding(.top, 4)
        case .paragraph(let text): inline(text).lineSpacing(3)
        case .item(let depth, let marker, let text):
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(marker).foregroundStyle(Theme.quiet).monospacedDigit()
                inline(text).lineSpacing(3)
            }.padding(.leading, CGFloat(depth) * 18)
        case .quote(let text):
            inline(text).foregroundStyle(Theme.quiet).padding(.leading, 12)
                .overlay(alignment: .leading) { Rectangle().fill(Theme.hairline).frame(width: 3) }
        case .code(let language, let code): CodeCard(language: language, code: code, onTest: onCode.map { action in { action(language, code) } })
        case .rule: Divider()
        case .table(let rows): table(rows)
        }
    }

    private func inline(_ text: String) -> Text { Text(Self.inline(text)) }

    static func inline(_ text: String) -> AttributedString {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace, failurePolicy: .returnPartiallyParsedIfPossible)
        var result = (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
        for run in result.runs where run.link != nil && run.link?.scheme != "https" { result[run.range].link = nil }
        return result
    }

    private func table(_ rows: [[String]]) -> some View {
        ScrollView(.horizontal, showsIndicators: false) {
            Grid(alignment: .leading, horizontalSpacing: 18, verticalSpacing: 6) {
                ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                    GridRow { ForEach(Array(row.enumerated()), id: \.offset) { _, cell in inline(cell).fontWeight(index == 0 ? .semibold : .regular) } }
                    if index == 0 { Divider() }
                }
            }
        }
    }

    static func parse(_ text: String) -> [Block] {
        var blocks: [Block] = []
        var paragraph: [String] = []
        func flush() {
            if !paragraph.isEmpty { blocks.append(.paragraph(paragraph.joined(separator: "\n"))) }
            paragraph = []
        }
        let lines = text.components(separatedBy: "\n")
        var index = 0
        while index < lines.count {
            let line = lines[index]
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if let fence = fence(trimmed) {
                flush()
                let language = String(trimmed.dropFirst(fence.count)).trimmingCharacters(in: .whitespaces)
                var code: [String] = []
                index += 1
                while index < lines.count {
                    let candidate = lines[index].trimmingCharacters(in: .whitespaces)
                    if candidate.hasPrefix(fence), candidate.allSatisfy({ $0 == fence.first }) { break }
                    code.append(lines[index])
                    index += 1
                }
                blocks.append(.code(language, code.joined(separator: "\n")))
            } else if trimmed.isEmpty { flush() }
            else if trimmed.hasPrefix("#"), let space = trimmed.firstIndex(of: " "), trimmed[..<space].allSatisfy({ $0 == "#" }), trimmed[..<space].count <= 6 {
                flush()
                blocks.append(.heading(trimmed[..<space].count, String(trimmed[space...]).trimmingCharacters(in: .whitespaces)))
            } else if ["---", "***", "___"].contains(trimmed) { flush(); blocks.append(.rule) }
            else if trimmed.hasPrefix(">") {
                flush()
                blocks.append(.quote(trimmed.drop { $0 == ">" || $0 == " " }.description))
            } else if trimmed.hasPrefix("|"), index + 1 < lines.count, lines[index + 1].contains("---") {
                flush()
                var rows = [cells(trimmed)]
                index += 2
                while index < lines.count, lines[index].trimmingCharacters(in: .whitespaces).hasPrefix("|") {
                    rows.append(cells(lines[index]))
                    index += 1
                }
                blocks.append(.table(rows))
                continue
            } else if let item = listItem(line) { flush(); blocks.append(item) }
            else { paragraph.append(line) }
            index += 1
        }
        flush()
        return blocks
    }

    private static func fence(_ line: String) -> String? {
        for mark: Character in ["`", "~"] {
            let run = line.prefix { $0 == mark }
            if run.count >= 3 { return String(run) }
        }
        return nil
    }
    private static func cells(_ line: String) -> [String] {
        line.trimmingCharacters(in: CharacterSet(charactersIn: "| \t")).components(separatedBy: "|").map { $0.trimmingCharacters(in: .whitespaces) }
    }
    private static func listItem(_ line: String) -> Block? {
        let indent = line.prefix { $0 == " " || $0 == "\t" }.count
        let rest = line.dropFirst(indent)
        if let first = rest.first, "-*+".contains(first), rest.dropFirst().first == " " {
            return .item(indent / 2, "•", String(rest.dropFirst(2)))
        }
        let digits = rest.prefix { $0.isNumber }
        if !digits.isEmpty, digits.count <= 3, rest.dropFirst(digits.count).hasPrefix(". ") {
            return .item(indent / 2, "\(digits).", String(rest.dropFirst(digits.count + 2)))
        }
        return nil
    }
}

struct CodeCard: View {
    var language: String
    var code: String
    var onTest: (() -> Void)?
    @State private var copied = false
    @State private var expanded = false
    private static let preview = 14

    static let runnable: Set<String> = ["html", "jsx", "tsx", "react", "svg", "javascript", "js", "css", "markdown", "md", "json", "typescript", "ts"]

    var body: some View {
        let name = language.split(separator: " ").first.map(String.init)?.lowercased() ?? ""
        let whole = code.count > 40_000 ? String(code.prefix(40_000)) + "\n…" : code
        let lines = whole.components(separatedBy: "\n")
        // A few lines more than the preview would save nothing.
        let long = lines.count > Self.preview + 4
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                Text(name.isEmpty ? "Code" : name).font(.caption.weight(.semibold)).foregroundStyle(Theme.quiet)
                Spacer()
                if let onTest, Self.runnable.contains(name) {
                    Button("Test in Lab", systemImage: "testtube.2", action: onTest)
                }
                Button(copied ? "Copied" : "Copy", systemImage: copied ? "checkmark" : "doc.on.doc") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(code, forType: .string)
                    copied = true
                    Task { try? await Task.sleep(nanoseconds: 1_500_000_000); copied = false }
                }
            }
            .buttonStyle(.borderless).controlSize(.small)
            .padding(.horizontal, 12).padding(.vertical, 7)
            Divider()
            ScrollView(.horizontal) {
                Text(long && !expanded ? lines.prefix(Self.preview).joined(separator: "\n") : whole)
                    .font(.system(size: 12, design: .monospaced)).fixedSize().padding(12)
            }
            if long {
                Divider()
                Button(expanded ? "Show less" : "Show all \(lines.count) lines") { expanded.toggle() }
                    .buttonStyle(.borderless).controlSize(.small).padding(.horizontal, 12).padding(.vertical, 7)
            }
        }
        .background(Color(nsColor: .textBackgroundColor), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(Theme.hairline))
    }
}
