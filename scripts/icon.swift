// Draws the app icon: a keep with one lit window, shaped like a prompt.
import AppKit

let out = URL(fileURLWithPath: CommandLine.arguments[1])
try! FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

func draw(_ size: CGFloat) {
    let u = size / 1024
    func rect(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat) -> NSRect { NSRect(x: x * u, y: y * u, width: w * u, height: h * u) }
    let tile = NSBezierPath(roundedRect: rect(100, 100, 824, 824), xRadius: 186 * u, yRadius: 186 * u)
    NSGraphicsContext.saveGraphicsState()
    let shadow = NSShadow()
    shadow.shadowColor = NSColor.black.withAlphaComponent(0.3); shadow.shadowBlurRadius = 20 * u; shadow.shadowOffset = NSSize(width: 0, height: -10 * u)
    shadow.set(); NSColor.black.setFill(); tile.fill()
    NSGraphicsContext.restoreGraphicsState()
    NSGraphicsContext.saveGraphicsState()
    tile.addClip()
    NSGradient(colors: [NSColor(srgbRed: 0.05, green: 0.13, blue: 0.20, alpha: 1), NSColor(srgbRed: 0.13, green: 0.32, blue: 0.40, alpha: 1), NSColor(srgbRed: 0.93, green: 0.62, blue: 0.36, alpha: 1)],
               atLocations: [0, 0.62, 1], colorSpace: .sRGB)!.draw(in: rect(100, 100, 824, 824), angle: -90)
    // The keep: a tower with two corner turrets, standing on the lower edge.
    let stone = NSBezierPath()
    stone.append(NSBezierPath(rect: rect(330, 60, 364, 560)))
    for x in [270.0, 624.0] { stone.append(NSBezierPath(rect: rect(x, 60, 130, 600))) }
    for x in [250.0, 314.0, 378.0] { stone.append(NSBezierPath(rect: rect(x, 650, 42, 56))) }
    for x in [604.0, 668.0, 732.0] { stone.append(NSBezierPath(rect: rect(x, 650, 42, 56))) }
    stone.append(NSBezierPath(rect: rect(250, 620, 170, 44))); stone.append(NSBezierPath(rect: rect(604, 620, 170, 44)))
    for x in [440.0, 508.0, 562.0] { stone.append(NSBezierPath(rect: rect(x, 610, 36, 46))) }
    stone.windingRule = .nonZero
    NSColor(srgbRed: 0.965, green: 0.945, blue: 0.90, alpha: 1).setFill(); stone.fill()
    // The lit window: a prompt mark and its cursor.
    let glow = NSShadow(); glow.shadowColor = NSColor(srgbRed: 1, green: 0.66, blue: 0.2, alpha: 0.9); glow.shadowBlurRadius = 46 * u; glow.set()
    NSColor(srgbRed: 0.90, green: 0.50, blue: 0.08, alpha: 1).set()
    let mark = NSBezierPath()
    mark.move(to: NSPoint(x: 436 * u, y: 470 * u)); mark.line(to: NSPoint(x: 520 * u, y: 390 * u)); mark.line(to: NSPoint(x: 436 * u, y: 310 * u))
    mark.lineWidth = 44 * u; mark.lineCapStyle = .round; mark.lineJoinStyle = .round; mark.stroke()
    NSBezierPath(roundedRect: rect(534, 288, 92, 44), xRadius: 22 * u, yRadius: 22 * u).fill()
    NSGraphicsContext.restoreGraphicsState()
}

for (points, scale) in [(16, 1), (16, 2), (32, 1), (32, 2), (128, 1), (128, 2), (256, 1), (256, 2), (512, 1), (512, 2)] {
    let pixels = points * scale
    let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
    draw(CGFloat(pixels))
    NSGraphicsContext.current?.flushGraphics()
    try! bitmap.representation(using: .png, properties: [:])!.write(to: out.appendingPathComponent("icon_\(points)x\(points)\(scale == 2 ? "@2x" : "").png"))
}
