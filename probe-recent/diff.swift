// diff.swift <a> <b>: size of each and the share of differing pixels.
import AppKit
func pixels(_ path: String) -> (Int, Int, [UInt8])? {
    guard let image = NSImage(contentsOf: URL(fileURLWithPath: path)) else { return nil }
    var rect = CGRect(origin: .zero, size: image.size)
    guard let cg = image.cgImage(forProposedRect: &rect, context: nil, hints: nil) else { return nil }
    let w = cg.width, h = cg.height
    var data = [UInt8](repeating: 0, count: w * h * 4)
    let ctx = CGContext(data: &data, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    ctx.draw(cg, in: CGRect(x: 0, y: 0, width: w, height: h))
    return (w, h, data)
}
let a = pixels(CommandLine.arguments[1]), b = pixels(CommandLine.arguments[2])
guard let (aw, ah, ad) = a, let (bw, bh, bd) = b else { print("UNREADABLE"); exit(0) }
if aw != bw || ah != bh { print("SIZE \(aw)x\(ah) vs \(bw)x\(bh)"); exit(0) }
var differ = 0
for i in stride(from: 0, to: ad.count, by: 4) where abs(Int(ad[i]) - Int(bd[i])) > 2 || abs(Int(ad[i+1]) - Int(bd[i+1])) > 2 || abs(Int(ad[i+2]) - Int(bd[i+2])) > 2 { differ += 1 }
print("SIZE \(aw)x\(ah) DIFF \(String(format: "%.4f", Double(differ) * 100 / Double(aw * ah)))%")
