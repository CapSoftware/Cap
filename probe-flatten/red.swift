// red.swift <image>: how many pixels are strong red.
import AppKit
let url = URL(fileURLWithPath: CommandLine.arguments[1])
guard let image = NSImage(contentsOf: url) else { print("UNREADABLE"); exit(0) }
var rect = CGRect(origin: .zero, size: image.size)
let cg = image.cgImage(forProposedRect: &rect, context: nil, hints: nil)!
let rep = NSBitmapImageRep(cgImage: cg)
var red = 0
for y in 0..<rep.pixelsHigh { for x in 0..<rep.pixelsWide {
    guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { continue }
    if c.redComponent > 0.8 && c.greenComponent < 0.25 && c.blueComponent < 0.25 { red += 1 }
} }
print("red=\(red) size=\(rep.pixelsWide)x\(rep.pixelsHigh)")
