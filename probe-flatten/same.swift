// same.swift <a> <b>: pixels that differ between two images.
import AppKit
func rep(_ path: String) -> NSBitmapImageRep? {
    guard let image = NSImage(contentsOf: URL(fileURLWithPath: path)) else { return nil }
    var rect = CGRect(origin: .zero, size: image.size)
    guard let cg = image.cgImage(forProposedRect: &rect, context: nil, hints: nil) else { return nil }
    return NSBitmapImageRep(cgImage: cg)
}
guard let a = rep(CommandLine.arguments[1]), let b = rep(CommandLine.arguments[2]) else { print("UNREADABLE"); exit(0) }
if a.pixelsWide != b.pixelsWide || a.pixelsHigh != b.pixelsHigh {
    print("size differs \(a.pixelsWide)x\(a.pixelsHigh) vs \(b.pixelsWide)x\(b.pixelsHigh)"); exit(0)
}
var diff = 0
for y in 0..<a.pixelsHigh { for x in 0..<a.pixelsWide {
    var p = [Int](repeating: 0, count: 4), q = [Int](repeating: 0, count: 4)
    a.getPixel(&p, atX: x, y: y); b.getPixel(&q, atX: x, y: y)
    if p != q { diff += 1 }
} }
print("diff=\(diff) size=\(a.pixelsWide)x\(a.pixelsHigh)")
