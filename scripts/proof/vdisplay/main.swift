// vdisplay: create a virtual display at a high refresh rate and animate a
// full-screen window on it every frame, so a recorder can be measured above
// 60 fps on a Mac whose real panel is 60 Hz.
//   vdisplay <width> <height> <hz> <seconds>
// Prints "display <id>" once the display is up, then runs for <seconds>.
import AppKit
import CoreGraphics

let args = CommandLine.arguments
let width = UInt32(args.count > 1 ? args[1] : "1920") ?? 1920
let height = UInt32(args.count > 2 ? args[2] : "1080") ?? 1080
let hz = Double(args.count > 3 ? args[3] : "120") ?? 120
let seconds = Double(args.count > 4 ? args[4] : "30") ?? 30

let app = NSApplication.shared
app.setActivationPolicy(.accessory)

let descriptor = CGVirtualDisplayDescriptor()
descriptor.setDispatchQueue(DispatchQueue.main)
descriptor.name = "Proof \(Int(hz)) Hz"
descriptor.maxPixelsWide = width
descriptor.maxPixelsHigh = height
descriptor.sizeInMillimeters = CGSize(width: 600, height: 340)
descriptor.productID = 0x1234
descriptor.vendorID = 0x3456
descriptor.serialNum = 0x0001
guard let display = CGVirtualDisplay(descriptor: descriptor) else {
    print("error: could not create a virtual display"); exit(2)
}
let settings = CGVirtualDisplaySettings()
settings.hiDPI = 0
settings.modes = [CGVirtualDisplayMode(width: UInt(width), height: UInt(height), refreshRate: hz)]
guard display.apply(settings) else { print("error: mode not applied"); exit(3) }

final class Flicker: NSView {
    var frame_ = 0
    override func draw(_ dirtyRect: NSRect) {
        frame_ += 1
        // A different colour every frame, and a moving bar, so every frame is unique.
        NSColor(calibratedHue: CGFloat(frame_ % 360) / 360, saturation: 0.8, brightness: 0.9, alpha: 1).setFill()
        bounds.fill()
        NSColor.white.setFill()
        NSRect(x: CGFloat((frame_ * 13) % Int(bounds.width)), y: 0, width: 40, height: bounds.height).fill()
    }
}

DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) {
    let id = display.displayID
    let screen = NSScreen.screens.first { ($0.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value == id }
    let mode = CGDisplayCopyDisplayMode(id)
    print("display \(id) mode \(mode?.width ?? 0)x\(mode?.height ?? 0)@\(mode?.refreshRate ?? 0) screen \(screen != nil)")
    fflush(stdout)
    guard let screen = screen else { return }
    let window = NSWindow(contentRect: screen.frame, styleMask: .borderless, backing: .buffered, defer: false, screen: screen)
    window.level = .screenSaver
    let view = Flicker(frame: screen.frame)
    window.contentView = view
    window.setFrame(screen.frame, display: true)
    window.orderFrontRegardless()
    if #available(macOS 14.0, *) {
        let link = view.displayLink(target: Ticker.shared, selector: #selector(Ticker.tick))
        Ticker.shared.view = view
        link.add(to: .main, forMode: .common)
    }
}

final class Ticker: NSObject {
    static let shared = Ticker()
    weak var view: NSView?
    @objc func tick() { view?.needsDisplay = true }
}

DispatchQueue.main.asyncAfter(deadline: .now() + seconds) { exit(0) }
app.run()
