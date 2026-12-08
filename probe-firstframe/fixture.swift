// fixture.swift <out.png>: white 1400x900 RGB with three words.
import AppKit
let w = 1400, h = 900
let space = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: space, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
ctx.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
ctx.translateBy(x: 0, y: CGFloat(h)); ctx.scaleBy(x: 1, y: -1)
NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: true)
let font = NSFont.boldSystemFont(ofSize: 110)
let attrs: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: NSColor.black]
("PELICAN" as NSString).draw(at: NSPoint(x: 330, y: 380), withAttributes: attrs)
("TORNADO" as NSString).draw(at: NSPoint(x: 120, y: 700), withAttributes: attrs)
("MEADOW" as NSString).draw(at: NSPoint(x: 820, y: 700), withAttributes: attrs)
let image = ctx.makeImage()!
let rep = NSBitmapImageRep(cgImage: image)
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
