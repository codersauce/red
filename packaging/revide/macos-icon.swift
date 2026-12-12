// Run from the repo root with swift packaging/revide/macos-icon.swift after
// changing revide.svg. AppKit uses the PNG while running and the ICNS in Finder.
import AppKit

let directory = URL(fileURLWithPath: "images/revide", isDirectory: true)
let source = try XMLDocument(contentsOf: directory.appendingPathComponent("revide.svg"))
let artwork = source.rootElement()!.elements(forName: "g")[0]
let transform = artwork.attribute(forName: "transform")!
let caret = artwork.elements(forName: "rect")[1].attribute(forName: "width")!
let originalWidth = caret.stringValue
let files = FileManager.default
let temp = files.temporaryDirectory.appendingPathComponent(UUID().uuidString)
let iconset = temp.appendingPathComponent("Revide.iconset")
try files.createDirectory(at: iconset, withIntermediateDirectories: true)
defer { try? files.removeItem(at: temp) }

// The macOS tile occupies 824 of 1024 pixels. Snap both margins to whole
// pixels at smaller sizes so opposite edges have the same coverage.
func render(_ size: Int) throws -> Data {
    let margin = (100.0 * Double(size) / 1024.0).rounded()
    let inset = margin * 1024.0 / Double(size)
    let scale = (1024 - 2 * inset) / 1024
    transform.stringValue = "translate(\(inset) \(inset)) scale(\(scale))"
    // Keep at least one visible pixel of the cream caret at 16 px.
    caret.stringValue = size == 16 ? "85" : originalWidth
    let image = NSImage(data: source.xmlData)!
    let pixels = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
        isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
    )!
    NSGraphicsContext.saveGraphicsState()
    defer { NSGraphicsContext.restoreGraphicsState() }
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: pixels)!
    image.draw(in: NSRect(x: 0, y: 0, width: size, height: size))
    return pixels.representation(using: .png, properties: [:])!
}

for size in [16, 32, 128, 256, 512] {
    let name = "icon_\(size)x\(size)"
    try render(size).write(to: iconset.appendingPathComponent("\(name).png"))
    try render(size * 2).write(to: iconset.appendingPathComponent("\(name)@2x.png"))
}
let compiler = Process()
compiler.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
compiler.arguments = ["--convert", "icns", iconset.path]
try compiler.run()
compiler.waitUntilExit()
guard compiler.terminationStatus == 0 else { exit(compiler.terminationStatus) }

for (input, output) in [(temp.appendingPathComponent("Revide.icns"), "Revide.icns"),
                        (iconset.appendingPathComponent("icon_512x512@2x.png"), "revide-macos.png")] {
    try Data(contentsOf: input).write(to: directory.appendingPathComponent(output), options: .atomic)
}
