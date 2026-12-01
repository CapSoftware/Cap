// vdisplay: a screen that changes every display frame, for measuring capture
// above 60 fps.
//   vdisplay main <seconds>                       animate the main display (a real 120 Hz panel)
//   vdisplay <width> <height> <hz> <seconds>      create a virtual display at <hz> and animate it
// Prints "display <id> mode <w>x<h>@<hz>" once the screen is animating.
import AppKit
import CoreGraphics

let args = CommandLine.arguments
let onMain = args.count > 1 && args[1] == "main"
let seconds = Double(args.last ?? "30") ?? 30

let app = NSApplication.shared
app.setActivationPolicy(.accessory)

var virtual: CGVirtualDisplay?
if !onMain {
    let width = UInt32(args.count > 1 ? args[1] : "1920") ?? 1920
    let height = UInt32(args.count > 2 ? args[2] : "1080") ?? 1080
    let hz = Double(args.count > 3 ? args[3] : "120") ?? 120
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
    virtual = display
}

final class Flicker: NSView {
    var count = 0
    override func draw(_ dirtyRect: NSRect) {
        count += 1
        // A different colour every frame and a moving bar: every frame is unique.
        NSColor(calibratedHue: CGFloat(count % 360) / 360, saturation: 0.8, brightness: 0.9, alpha: 1).setFill()
        bounds.fill()
        NSColor.white.setFill()
        NSRect(x: CGFloat((count * 13) % max(1, Int(bounds.width))), y: 0, width: 40, height: bounds.height).fill()
    }
}

final class Ticker: NSObject {
    static let shared = Ticker()
    weak var view: NSView?
    @objc func tick() { view?.needsDisplay = true }
}

DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) {
    let id = virtual?.displayID ?? CGMainDisplayID()
    let screen = NSScreen.screens.first { ($0.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value == id }
    let mode = CGDisplayCopyDisplayMode(id)
    guard let screen = screen else { print("error: display \(id) has no screen"); exit(4) }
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
    print("display \(id) mode \(mode?.width ?? 0)x\(mode?.height ?? 0)@\(Int((mode?.refreshRate ?? 0).rounded()))")
    fflush(stdout)
}

DispatchQueue.main.asyncAfter(deadline: .now() + seconds) { exit(0) }
app.run()
