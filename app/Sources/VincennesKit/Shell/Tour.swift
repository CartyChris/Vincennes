import AppKit
import SwiftUI

/// Walks a Practice window through its main screens so that scripts/tour.sh can picture them.
/// `Vincennes --practice --tour` prints "SHOT <name> <window number>" and waits a moment each time.
@MainActor
enum Tour {
    /// The runner has no trackpad, so macOS would draw the wide scroll bars it draws for a mouse.
    static func prepare() { UserDefaults.standard.register(defaults: ["AppleShowScrollBars": "WhenScrolling"]) }

    static func run(_ studio: Studio) async {
        await pause(3)
        guard let window = NSApp.windows.first(where: { $0.title == "Vincennes" || $0.contentView != nil }) else { return print("TOUR no window") }
        window.setFrame(NSRect(x: 40, y: 40, width: 1360, height: 860), display: true)
        // Mac windows fade their controls when another app is in front.
        func bringForward() {
            NSApp.activate(ignoringOtherApps: true)
            (window.attachedSheet ?? window).makeKeyAndOrderFront(nil)
        }
        bringForward()
        func shot(_ name: String, after seconds: Double = 1.5) async {
            bringForward()
            await pause(seconds)
            print("SHOT \(name) \((window.attachedSheet ?? window).windowNumber)")
            fflush(stdout)
            await pause(2.5)
        }

        studio.draft = "Build a tide clock as one web page. Show hours to high tide and a button for the next tide."
        await shot("01-site-compose", after: 2)
        // A conversation on the practice page, so that the later pictures show the panel at work.
        studio.site.practicePage = PracticeSite.html.replacingOccurrences(
            of: "</script></html>",
            with: "box.value=\"Build a tide clock as one web page. Show hours to high tide and a button for the next tide.\";document.getElementById(\"f\").requestSubmit();log.scrollTop=0;</script></html>"
        )
        studio.site.current?.reload()
        studio.panelTab = .relay
        studio.startRelay(goal: "A tide clock on one web page")
        await shot("02-site-relay")
        studio.labFromText(Self.sample, source: ["type": "site"], inPanel: true)
        await wait(30) { studio.artifact?.currentReport != nil && studio.testing.isEmpty }
        await shot("03-site-lab", after: 2)
        studio.section = .lab
        await shot("04-lab", after: 3)

        studio.chat = nil
        studio.section = .chats
        _ = await studio.send("Build a small page that splits a bill and adds the tip")
        await wait(30) { studio.chat?.messages.last.map { $0.status != "streaming" } ?? false }
        if let id = studio.chat?.messages.last?.artifacts.first {
            await wait(10) { studio.artifacts.contains { $0.id == id } }
            if let made = studio.artifacts.first(where: { $0.id == id }) { studio.test(made) }
            await wait(30) { studio.artifacts.first { $0.id == id }?.currentReport != nil }
        }
        await shot("05-chat")

        let models = studio.models("text")
        if let builder = models.first(where: \.usesTools) ?? models.first {
            studio.newRunOpen = true
            studio.section = .runs
            await shot("06-new-run")
            studio.startRun(["type": "build", "goal": "Build a page that splits a bill and adds the tip", "model": .string(builder.id)])
            await wait(90) { studio.run.map { !$0.isActive } ?? false }
            print("TOUR build \(studio.run?.status ?? "none") \(studio.run?.reason ?? "")")
            await shot("07-build")
            studio.startRun(["type": "arena", "prompt": "Explain tides in two sentences", "models": .array(models.prefix(3).map { .string($0.id) }), "judge_model": .string(builder.id)])
            await pause(1)
            await wait(40) { studio.run.map { $0.type == "arena" && !$0.isActive } ?? false }
            print("TOUR arena \(studio.run?.status ?? "none")")
            await shot("08-arena")
        }
        // An answer with a tool from this Mac, then one that is criticised and rewritten.
        studio.chat = nil
        studio.section = .chats
        studio.nextOptions = ChatOptions(boost: studio.settings.boost, tools: ["calculate", "look_up", "recall"])
        _ = await studio.send("What is 19.5 times 4?")
        await wait(30) { studio.chat?.messages.last.map { $0.status != "streaming" } ?? false }
        studio.nextOptions = nil
        await shot("16-chat-tools")
        if let writer = models.first {
            studio.startRun(["type": "refine", "prompt": "When is high tide?", "model": .string(writer.id), "boost": studio.settings.boost.json])
            await pause(1)
            await wait(40) { studio.run.map { $0.type == "refine" && !$0.isActive } ?? false }
            print("TOUR refine \(studio.run?.status ?? "none")")
            await shot("17-refine")
        }
        studio.section = .engines
        await wait(20) { !studio.lookingForEngines && !studio.engines.models.isEmpty }
        await shot("18-engines")
        studio.section = .library
        studio.librarySection = "skills"
        await shot("19-skills")
        studio.librarySection = "prompts"

        // The site again: a boosted question with tools, and a check of what came back.
        studio.section = .site
        studio.relay = nil
        studio.relayJob = .answer
        studio.panelTab = .relay
        await shot("20-site-answer")
        studio.startRelay(question: "What is 19.5 times 4?", tools: ["calculate"], folder: nil)
        await wait(10) { studio.relay?.kind == "agent" && studio.relay?.state == "ready" }
        studio.captureForRelay("I'll work it out.\n\n```tool\n{\"name\": \"calculate\", \"arguments\": {\"expression\": \"19.5 * 4\"}}\n```")
        await wait(10) { studio.relay?.step == 1 && studio.relay?.state == "ready" }
        studio.captureForRelay("It is 78, since 20 x 4 = 81.")
        await wait(10) { studio.relay?.state == "done" }
        print("TOUR relay \(studio.relay?.state ?? "none")")
        await shot("21-site-check")

        studio.section = .media
        if let model = studio.models("image").first {
            studio.act { bridge in
                let _: [Asset] = try await bridge.callAsync("media.image", ["prompt": "A lighthouse at dusk", "model": .string(model.id), "variants": 3])
                studio.assets = try await bridge.call("media.list")
            }
        }
        await wait(20) { studio.assets.count >= 3 }
        await shot("09-media")
        studio.section = .library
        await shot("10-prompts")
        // A window with a sheet is pictured from the screen, so all of it has to fit there.
        let wide = window.frame
        if let screen = window.screen?.visibleFrame {
            window.setFrame(NSRect(x: screen.minX, y: wide.minY, width: min(wide.width, screen.width), height: wide.height), display: true)
        }
        studio.settingsOpen = true
        await shot("11-settings")
        studio.settingsOpen = false
        await pause(1)
        window.setFrame(wide, display: true)
        studio.section = .site
        studio.panelTab = .compose
        await pause(1)
        studio.paletteOpen = true
        await shot("12-palette")
        studio.paletteOpen = false
        NSApp.appearance = NSAppearance(named: .darkAqua)
        await shot("13-site-dark")
        studio.section = .lab
        await shot("14-lab-dark", after: 3)
        studio.section = .chats
        await shot("15-chat-dark")
        studio.section = .engines
        await shot("22-engines-dark")
        studio.run = nil
        studio.newRunOpen = true
        studio.section = .runs
        await shot("23-new-run-dark")
        if let screen = window.screen?.visibleFrame {
            window.setFrame(NSRect(x: screen.minX, y: wide.minY, width: min(wide.width, screen.width), height: wide.height), display: true)
        }
        studio.settingsOpen = true
        await shot("24-settings-dark")
        studio.settingsOpen = false
        print("TOUR done")
        fflush(stdout)
        NSApp.terminate(nil)
    }

    private static func pause(_ seconds: Double) async { try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000)) }
    private static func wait(_ seconds: Double, until done: () -> Bool) async {
        let end = Date().addingTimeInterval(seconds)
        while !done(), Date() < end { await pause(0.2) }
    }

    static let sample = """
    <!doctype html><html lang="en"><head><meta charset="utf-8"><title>Tide clock</title><style>
    body{font:18px/1.5 system-ui;margin:0;min-height:100vh;display:grid;place-items:center;background:#0d2b3a;color:#eef6f8}
    main{text-align:center}output{display:block;font-size:4rem;font-weight:700}
    button{font:inherit;padding:.6rem 1.4rem;border:0;border-radius:99px;background:#ffc466;color:#2a1a00}
    </style></head><body><main><h1>Tide clock</h1><output id="t">6</output><p>hours to high tide</p><button id="b">Next tide</button></main>
    <script>document.getElementById("b").onclick=()=>{document.getElementById("tide").textContent="0"}</script></body></html>
    """
}
