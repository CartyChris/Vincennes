import AppKit
import SwiftUI

public struct VincennesApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @State private var studio = VincennesApp.makeStudio()

    public init() {}

    @MainActor static func makeStudio() -> Studio {
        let practice = CommandLine.arguments.contains("--practice")
        if practice, CommandLine.arguments.contains("--tour") { Tour.prepare() }
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        let folder = support.appendingPathComponent(practice ? "Vincennes Practice" : "Vincennes", isDirectory: true)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        let bridge = try? CoreBridge(.init(dataDirectory: folder, practice: practice))
        AppDelegate.bridge = bridge
        let studio = Studio(bridge: bridge, practice: practice)
        AppDelegate.studio = studio
        if practice, CommandLine.arguments.contains("--tour") { Task { await Tour.run(studio) } }
        return studio
    }

    public var body: some Scene {
        Window("Vincennes", id: "main") {
            RootView(studio: studio).frame(minWidth: 980, minHeight: 620)
        }
        .defaultSize(width: 1360, height: 860)
        .commands { StudioCommands(studio: studio) }
    }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    static var bridge: CoreBridge?
    static weak var studio: Studio?
    private let services = TextServices()
    func applicationWillTerminate(_ notification: Notification) { Self.bridge?.shutDown() }
    func applicationDidFinishLaunching(_ notification: Notification) {
        // Needed when run straight from the build folder; harmless in the app bundle.
        NSApp.setActivationPolicy(.regular)
        NSApp.activate()
        NSApp.servicesProvider = services
    }
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
}

/// "Ask in Vincennes" and "Check Answer in Vincennes", in the Services menu of any app with text selected.
@MainActor
final class TextServices: NSObject {
    @objc func ask(_ pasteboard: NSPasteboard, userData: String, error: AutoreleasingUnsafeMutablePointer<NSString>) { take(pasteboard, .ask) }
    @objc func check(_ pasteboard: NSPasteboard, userData: String, error: AutoreleasingUnsafeMutablePointer<NSString>) { take(pasteboard, .check) }

    private func take(_ pasteboard: NSPasteboard, _ use: HandedText.Use) {
        guard let text = pasteboard.string(forType: .string), !text.isEmpty else { return }
        // Only shown. The person decides whether it is sent, and where.
        AppDelegate.studio?.handed = HandedText(use: use, text: text)
        NSApp.activate()
    }
}

struct StudioCommands: Commands {
    let studio: Studio
    var body: some Commands {
        CommandGroup(replacing: .appSettings) { Button("Settings…") { studio.settingsOpen = true }.keyboardShortcut(",") }
        CommandGroup(replacing: .newItem) {
            Button("New Venice Tab") { studio.section = .site; studio.site.open() }.keyboardShortcut("t")
            Button("New API Chat") { studio.chat = nil; studio.section = .chats }.keyboardShortcut("n")
            Button("New Run") { studio.run = nil; studio.newRunOpen = true; studio.section = .runs }.keyboardShortcut("n", modifiers: [.command, .shift])
            Divider()
            Button("Close Venice Tab") { if let id = studio.site.selected { studio.site.close(id) } }.keyboardShortcut("w").disabled(studio.section != .site || studio.site.tabs.isEmpty)
        }
        CommandGroup(after: .textEditing) { Button("Find on Page") { studio.site.findOpen.toggle() }.keyboardShortcut("f").disabled(studio.section != .site) }
        CommandGroup(after: .sidebar) {
            Button(studio.panelOpen ? "Hide Studio Panel" : "Show Studio Panel") { withAnimation(.snappy) { studio.panelOpen.toggle() } }.keyboardShortcut("j").disabled(studio.section != .site)
            Button(studio.panelDocked ? "Float Studio Panel Over the Page" : "Dock Studio Panel Beside the Page") { withAnimation(.snappy) { studio.panelDocked.toggle(); studio.panelOpen = true } }
                .keyboardShortcut("j", modifiers: [.command, .option]).disabled(studio.section != .site)
            Divider()
            Button("Reload Page") { studio.site.current?.reload() }.keyboardShortcut("r").disabled(studio.section != .site)
            Button("Zoom In") { zoom(1.1) }.keyboardShortcut("+")
            Button("Zoom Out") { zoom(1 / 1.1) }.keyboardShortcut("-")
            Button("Actual Size") { studio.site.current?.webView.pageZoom = 1 }.keyboardShortcut("0")
        }
        CommandMenu("Go") {
            Button("Go to or Search…") { studio.paletteOpen.toggle() }.keyboardShortcut("k", modifiers: [.command, .shift]).disabled(studio.settingsOpen)
            Divider()
            ForEach(Place.allCases) { place in Button(place.title) { studio.section = place }.keyboardShortcut(place.shortcut) }
            Divider()
            Button("Back") { studio.site.current?.webView.goBack() }.keyboardShortcut("[").disabled(studio.section != .site)
            Button("Forward") { studio.site.current?.webView.goForward() }.keyboardShortcut("]").disabled(studio.section != .site)
        }
    }
    private func zoom(_ factor: CGFloat) {
        guard let view = studio.site.current?.webView else { return }
        view.pageZoom = min(max(view.pageZoom * factor, 0.5), 3)
    }
}
