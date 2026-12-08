import AppKit
import ApplicationServices
import CoreGraphics
import Foundation
import Vision

// Real input and window helper for the round 3 overlay proofs on macOS.
// Every input goes through CGEvent at the HID tap, the same path a person's
// mouse and keyboard take.

let args = Array(CommandLine.arguments.dropFirst())
let source = CGEventSource(stateID: .hidSystemState)
let tap = CGEventTapLocation.cghidEventTap

func pauseMs(_ ms: Double) { usleep(UInt32(max(0.0, ms) * 1000.0)) }

func postMouse(_ type: CGEventType, _ x: Double, _ y: Double, clicks: Int64 = 1) {
    guard let ev = CGEvent(mouseEventSource: source, mouseType: type,
                           mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left) else { return }
    ev.setIntegerValueField(.mouseEventClickState, value: clicks)
    ev.post(tap: tap)
}

func postKey(_ code: CGKeyCode, down: Bool, flags: CGEventFlags = []) {
    guard let ev = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down) else { return }
    ev.flags = flags
    ev.post(tap: tap)
}

struct WinInfo {
    let wid: Int; let pid: Int32; let layer: Int; let owner: String; let name: String
    let x: Double; let y: Double; let w: Double; let h: Double
}

func num(_ v: Any?) -> Double {
    if let d = v as? Double { return d }
    if let i = v as? Int { return Double(i) }
    if let n = v as? NSNumber { return n.doubleValue }
    return 0
}

func allWindows(onScreen: Bool = true) -> [WinInfo] {
    let opts: CGWindowListOption = onScreen ? [.optionOnScreenOnly] : [.optionAll]
    let raw = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]] ?? []
    return raw.map { w in
        let b = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
        return WinInfo(
            wid: w[kCGWindowNumber as String] as? Int ?? 0,
            pid: Int32(w[kCGWindowOwnerPID as String] as? Int ?? 0),
            layer: w[kCGWindowLayer as String] as? Int ?? 0,
            owner: w[kCGWindowOwnerName as String] as? String ?? "",
            name: w[kCGWindowName as String] as? String ?? "",
            x: num(b["X"]), y: num(b["Y"]), w: num(b["Width"]), h: num(b["Height"]))
    }
}

func screenSize() -> (Double, Double) {
    let f = CGDisplayBounds(CGMainDisplayID())
    return (Double(f.width), Double(f.height))
}

// Vision OCR over a full-screen PNG. Returns screen-point centres of every
// line that contains `needle` (case-insensitive), best first.
func ocr(_ path: String, _ needle: String?, region: CGRect? = nil) -> [(Double, Double, Double, Double, String)] {
    guard let image = NSImage(contentsOfFile: path),
          let cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return [] }
    let (sw, sh) = screenSize()
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    req.recognitionLanguages = ["en-US", "de-DE"]
    let handler = VNImageRequestHandler(cgImage: cg, options: [:])
    try? handler.perform([req])
    var out: [(Double, Double, Double, Double, String)] = []
    for obs in req.results ?? [] {
        guard let cand = obs.topCandidates(1).first else { continue }
        var box = obs.boundingBox
        if let n = needle {
            guard let r = cand.string.lowercased().range(of: n.lowercased()) else { continue }
            if let b = try? cand.boundingBox(for: r)?.boundingBox { box = b }
        }
        let cx = Double(box.midX) * sw
        let cy = (1.0 - Double(box.midY)) * sh
        let bw = Double(box.width) * sw
        let bh = Double(box.height) * sh
        if let reg = region, !reg.contains(CGPoint(x: cx, y: cy)) { continue }
        out.append((cx, cy, bw, bh, cand.string))
    }
    return out
}

// A borderless window at desktop level that shows an image, standing in for
// the wallpaper. It sits under Finder's desktop icons, like a real wallpaper.
final class ImageView: NSView {
    let image: NSImage?
    let fill: NSColor
    init(frame: NSRect, image: NSImage?, fill: NSColor) {
        self.image = image; self.fill = fill
        super.init(frame: frame)
    }
    required init?(coder: NSCoder) { fatalError() }
    override func draw(_ dirtyRect: NSRect) {
        fill.setFill(); bounds.fill()
        image?.draw(in: bounds, from: .zero, operation: .sourceOver, fraction: 1.0)
    }
}

func colorFromHex(_ hex: String) -> NSColor {
    var s = hex
    if s.hasPrefix("#") { s.removeFirst() }
    let v = UInt32(s, radix: 16) ?? 0
    return NSColor(srgbRed: CGFloat((v >> 16) & 0xff) / 255, green: CGFloat((v >> 8) & 0xff) / 255,
                   blue: CGFloat(v & 0xff) / 255, alpha: 1)
}

func runBackdrop(_ path: String) -> Never {
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    var windows: [NSWindow] = []
    for screen in NSScreen.screens {
        let w = NSWindow(contentRect: screen.frame, styleMask: [.borderless], backing: .buffered, defer: false, screen: screen)
        w.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.desktopWindow)))
        w.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle]
        w.ignoresMouseEvents = true
        w.title = "r3-backdrop"
        let img = path.hasPrefix("#") ? nil : NSImage(contentsOfFile: path)
        let fill = path.hasPrefix("#") ? colorFromHex(path) : NSColor.black
        w.contentView = ImageView(frame: NSRect(origin: .zero, size: screen.frame.size), image: img, fill: fill)
        w.setFrame(screen.frame, display: true)
        w.orderFront(nil)
        windows.append(w)
    }
    print("BACKDROP_UP screens=\(NSScreen.screens.count)")
    fflush(stdout)
    app.run()
    exit(0)
}

// A plain titled window, the target a person would click or record.
func runTarget(title: String, x: Double, y: Double, w: Double, h: Double, hex: String) -> Never {
    let app = NSApplication.shared
    app.setActivationPolicy(.regular)
    let (_, sh) = screenSize()
    let rect = NSRect(x: x, y: sh - y - h, width: w, height: h)
    let win = NSWindow(contentRect: rect, styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
    win.title = title
    win.contentView = ImageView(frame: NSRect(origin: .zero, size: rect.size), image: nil, fill: colorFromHex(hex))
    let label = NSTextField(labelWithString: title)
    label.font = NSFont.systemFont(ofSize: 22, weight: .semibold)
    label.textColor = .white
    label.frame = NSRect(x: 16, y: 16, width: max(10, w - 32), height: 30)
    win.contentView?.addSubview(label)
    win.makeKeyAndOrderFront(nil)
    app.activate(ignoringOtherApps: true)
    print("TARGET_UP \(title)")
    fflush(stdout)
    app.run()
    exit(0)
}

guard let cmd = args.first else { exit(64) }
switch cmd {
case "backdrop":
    runBackdrop(args[1])
case "target":
    runTarget(title: args[1], x: Double(args[2])!, y: Double(args[3])!, w: Double(args[4])!, h: Double(args[5])!, hex: args[6])
case "screen":
    let (w, h) = screenSize()
    print("\(Int(w)) \(Int(h)) displays=\(NSScreen.screens.count)")
case "windows":
    // windows <pid|all> : every on-screen window of that process.
    let all = args.count < 2 || args[1] == "all"
    let pid = all ? 0 : Int32(args[1])!
    for w in allWindows() where all || w.pid == pid {
        print("wid=\(w.wid) pid=\(w.pid) layer=\(w.layer) owner=\(w.owner) name=\(w.name) rect=\(Int(w.x)),\(Int(w.y)),\(Int(w.w)),\(Int(w.h))")
    }
case "count-big":
    // count-big <pid> <minW> <minH>: on-screen windows of pid at least that big.
    let pid = Int32(args[1])!
    let mw = Double(args[2])!, mh = Double(args[3])!
    print(allWindows().filter { $0.pid == pid && $0.w >= mw && $0.h >= mh }.count)
case "wait-title":
    let title = args[1]
    let timeout = Double(args[2]) ?? 10000
    let start = Date()
    while Date().timeIntervalSince(start) * 1000 < timeout {
        if let w = allWindows().first(where: { $0.name == title && $0.w > 40 }) {
            print("OK \(w.wid) \(Int(w.x)) \(Int(w.y)) \(Int(w.w)) \(Int(w.h))"); exit(0)
        }
        pauseMs(50)
    }
    print("TIMEOUT"); exit(1)
case "wait-overlay":
    // wait-overlay <pid> <timeoutMs>: a screen-sized window of pid is up.
    let pid = Int32(args[1])!
    let timeout = Double(args[2]) ?? 10000
    let (sw, sh) = screenSize()
    let start = Date()
    while Date().timeIntervalSince(start) * 1000 < timeout {
        if allWindows().contains(where: { $0.pid == pid && $0.w >= sw - 2 && $0.h >= sh - 40 }) { print("OK"); exit(0) }
        pauseMs(40)
    }
    print("TIMEOUT"); exit(1)
case "overlay-count":
    let pid = Int32(args[1])!
    let (sw, sh) = screenSize()
    print(allWindows().filter { $0.pid == pid && $0.w >= sw - 2 && $0.h >= sh - 40 }.count)
case "move":
    postMouse(.mouseMoved, Double(args[1])!, Double(args[2])!)
case "pos":
    let p = CGEvent(source: nil)?.location ?? .zero
    print("\(Int(p.x)) \(Int(p.y))")
case "click":
    let x = Double(args[1])!, y = Double(args[2])!
    postMouse(.mouseMoved, x, y); pauseMs(90)
    postMouse(.leftMouseDown, x, y); pauseMs(50)
    postMouse(.leftMouseUp, x, y); pauseMs(60)
case "drag":
    let x0 = Double(args[1])!, y0 = Double(args[2])!, x1 = Double(args[3])!, y1 = Double(args[4])!
    postMouse(.mouseMoved, x0, y0); pauseMs(120)
    postMouse(.leftMouseDown, x0, y0); pauseMs(80)
    let steps = 24
    for i in 1...steps {
        let t = Double(i) / Double(steps)
        postMouse(.leftMouseDragged, x0 + (x1 - x0) * t, y0 + (y1 - y0) * t)
        pauseMs(16)
    }
    pauseMs(60)
    postMouse(.leftMouseUp, x1, y1); pauseMs(80)
case "key":
    let code = CGKeyCode(UInt16(args[1]) ?? 0)
    var flags: CGEventFlags = []
    for tok in args.dropFirst(2) {
        if tok == "cmd" { flags.insert(.maskCommand) }
        if tok == "shift" { flags.insert(.maskShift) }
        if tok == "alt" { flags.insert(.maskAlternate) }
        if tok == "ctrl" { flags.insert(.maskControl) }
    }
    postKey(code, down: true, flags: flags); pauseMs(60)
    postKey(code, down: false, flags: flags)
case "ocr":
    // ocr <png> [needle] [x y w h]: lines (or the needle) with screen centres.
    let needle = args.count > 2 && !args[2].isEmpty ? args[2] : nil
    var region: CGRect? = nil
    if args.count > 6 { region = CGRect(x: Double(args[3])!, y: Double(args[4])!, width: Double(args[5])!, height: Double(args[6])!) }
    let hits = ocr(args[1], needle, region: region)
    for h in hits { print(String(format: "%.1f %.1f %.1f %.1f %@", h.0, h.1, h.2, h.3, h.4)) }
    exit(hits.isEmpty ? 1 : 0)
case "activate":
    let pid = Int32(args[1])!
    NSRunningApplication(processIdentifier: pid)?.activate(options: [.activateAllWindows])
default:
    exit(64)
}
