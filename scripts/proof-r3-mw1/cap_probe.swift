import AppKit
import ApplicationServices
import CoreGraphics
import Foundation
import Vision

let args = Array(CommandLine.arguments.dropFirst())
let source = CGEventSource(stateID: .hidSystemState)
let tap = CGEventTapLocation.cghidEventTap

func pauseMs(_ ms: Double) { usleep(UInt32(max(0.0, ms) * 1000.0)) }

func postMouse(_ type: CGEventType, _ x: Double, _ y: Double) {
    guard let ev = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left) else { return }
    ev.post(tap: tap)
}

func postKey(_ code: CGKeyCode, down: Bool, flags: CGEventFlags = []) {
    guard let ev = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down) else { return }
    ev.flags = flags
    ev.post(tap: tap)
}

struct WinInfo {
    let wid: Int
    let pid: Int32
    let name: String
    let x: Double
    let y: Double
    let w: Double
    let h: Double
}

func num(_ v: Any?) -> Double {
    if let d = v as? Double { return d }
    if let i = v as? Int { return Double(i) }
    if let n = v as? NSNumber { return n.doubleValue }
    return 0
}

func allWindows() -> [WinInfo] {
    let raw = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    return raw.map { w in
        let b = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
        return WinInfo(
            wid: w[kCGWindowNumber as String] as? Int ?? 0,
            pid: Int32(w[kCGWindowOwnerPID as String] as? Int ?? 0),
            name: w[kCGWindowName as String] as? String ?? "",
            x: num(b["X"]), y: num(b["Y"]), w: num(b["Width"]), h: num(b["Height"])
        )
    }
}

func match(_ w: WinInfo, pid: Int32, title: String, minW: Double, maxW: Double, minH: Double, maxH: Double) -> Bool {
    if w.pid != pid { return false }
    if title != "*" && w.name != title { return false }
    return w.w >= minW && w.w <= maxW && w.h >= minH && w.h <= maxH
}

func axWindows(pid: Int32) -> [AXUIElement] {
    let appEl = AXUIElementCreateApplication(pid)
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(appEl, kAXWindowsAttribute as CFString, &value) == .success,
          let windows = value as? [AXUIElement] else { return [] }
    return windows
}

func axTitle(_ el: AXUIElement) -> String {
    var t: CFTypeRef?
    if AXUIElementCopyAttributeValue(el, kAXTitleAttribute as CFString, &t) == .success, let s = t as? String { return s }
    return ""
}

func setWinFrame(pid: Int32, title: String, x: Double, y: Double, w: Double, h: Double) -> Bool {
    let wins = axWindows(pid: pid)
    guard let win = wins.first(where: { axTitle($0) == title }) else { return false }
    for _ in 0..<3 {
        var size = CGSize(width: w, height: h)
        if let v = AXValueCreate(.cgSize, &size) { AXUIElementSetAttributeValue(win, kAXSizeAttribute as CFString, v) }
        var pt = CGPoint(x: x, y: y)
        if let v = AXValueCreate(.cgPoint, &pt) { AXUIElementSetAttributeValue(win, kAXPositionAttribute as CFString, v) }
        pauseMs(180)
    }
    return true
}

func recognize(_ path: String, langs: [String]) -> [VNRecognizedTextObservation] {
    guard let img = NSImage(contentsOfFile: path),
          let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return [] }
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    if !langs.isEmpty { req.recognitionLanguages = langs }
    let handler = VNImageRequestHandler(cgImage: cg, options: [:])
    try? handler.perform([req])
    return req.results ?? []
}

func imageSize(_ path: String) -> (Double, Double) {
    guard let rep = NSImageRep(contentsOfFile: path) else { return (0, 0) }
    return (Double(rep.pixelsWide), Double(rep.pixelsHigh))
}

func langsFromEnv() -> [String] {
    let raw = ProcessInfo.processInfo.environment["PROBE_OCR_LANGS"] ?? "en-US"
    return raw.split(separator: ",").map(String.init)
}

guard let cmd = args.first else { exit(64) }

switch cmd {
case "wait-win":
    // wait-win pid title minW maxW minH maxH timeoutMs
    let pid = Int32(args[1])!
    let title = args[2]
    let minW = Double(args[3])!, maxW = Double(args[4])!, minH = Double(args[5])!, maxH = Double(args[6])!
    let timeoutMs = Double(args[7]) ?? 20000
    let start = DispatchTime.now().uptimeNanoseconds
    while true {
        let found = allWindows().filter { match($0, pid: pid, title: title, minW: minW, maxW: maxW, minH: minH, maxH: maxH) }
        if let w = found.max(by: { $0.w * $0.h < $1.w * $1.h }) {
            print("OK \(w.wid) \(Int(w.x)) \(Int(w.y)) \(Int(w.w)) \(Int(w.h))")
            exit(0)
        }
        if Double(DispatchTime.now().uptimeNanoseconds - start) / 1e6 >= timeoutMs { print("TIMEOUT"); exit(1) }
        pauseMs(60)
    }

case "list-wins":
    let pid = Int32(args[1])!
    for w in allWindows() where w.pid == pid {
        print("\(w.wid) \(Int(w.x)) \(Int(w.y)) \(Int(w.w)) \(Int(w.h)) \(w.name.debugDescription)")
    }
    for el in axWindows(pid: pid) { print("AX \(axTitle(el).debugDescription)") }

case "resize-win":
    // resize-win pid title x y w h
    let pid = Int32(args[1])!
    let title = args[2]
    let x = Double(args[3])!, y = Double(args[4])!, w = Double(args[5])!, h = Double(args[6])!
    _ = setWinFrame(pid: pid, title: title, x: x, y: y, w: w, h: h)
    pauseMs(400)
    if let cur = allWindows().first(where: { $0.pid == pid && $0.name == title }) {
        print("OK \(cur.wid) \(Int(cur.x)) \(Int(cur.y)) \(Int(cur.w)) \(Int(cur.h))")
        exit(0)
    }
    print("NOWIN")
    exit(1)

case "screen":
    let f = NSScreen.main?.frame ?? .zero
    let scale = NSScreen.main?.backingScaleFactor ?? 1
    print("\(Int(f.width)) \(Int(f.height)) \(scale)")

case "activate":
    let pid = Int32(args[1])!
    let appEl = AXUIElementCreateApplication(pid)
    AXUIElementSetAttributeValue(appEl, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    NSRunningApplication(processIdentifier: pid)?.activate()

case "move":
    postMouse(.mouseMoved, Double(args[1])!, Double(args[2])!)

case "click":
    let x = Double(args[1])!, y = Double(args[2])!
    postMouse(.mouseMoved, x, y)
    pauseMs(80)
    postMouse(.leftMouseDown, x, y)
    pauseMs(50)
    postMouse(.leftMouseUp, x, y)

case "scroll":
    // scroll x y totalPixels (positive scrolls content up / view down)
    let x = Double(args[1])!, y = Double(args[2])!
    let total = Int(args[3])!
    let sign: Int32 = total >= 0 ? -1 : 1
    var remaining = abs(total)
    postMouse(.mouseMoved, x, y)
    pauseMs(120)
    while remaining > 0 {
        let step = min(40, remaining)
        if let ev = CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 1, wheel1: sign * Int32(step), wheel2: 0, wheel3: 0) {
            ev.location = CGPoint(x: x, y: y)
            ev.post(tap: tap)
        }
        remaining -= step
        pauseMs(16)
    }

case "key":
    let code = CGKeyCode(UInt16(args[1]) ?? 0)
    var flags: CGEventFlags = []
    for tok in args.dropFirst(2) {
        if tok == "cmd" { flags.insert(.maskCommand) }
        if tok == "shift" { flags.insert(.maskShift) }
    }
    postKey(code, down: true, flags: flags)
    pauseMs(50)
    postKey(code, down: false, flags: flags)

case "dump-ocr":
    // prints: relX relY imgX imgY imgW imgH text
    let path = args[1]
    let (iw, ih) = imageSize(path)
    for obs in recognize(path, langs: langsFromEnv()) {
        guard let cand = obs.topCandidates(1).first else { continue }
        let b = obs.boundingBox
        print(String(format: "%.4f %.4f %d %d %d %d %@", Double(b.midX), 1.0 - Double(b.midY),
                     Int(Double(b.minX) * iw), Int((1.0 - Double(b.maxY)) * ih), Int(Double(b.width) * iw), Int(Double(b.height) * ih), cand.string))
    }

case "find-text":
    // find-text path query winX winY winW winH [minRelY maxRelY] -> screen point
    let path = args[1]
    let query = args[2].lowercased()
    let wx = Double(args[3])!, wy = Double(args[4])!, ww = Double(args[5])!, wh = Double(args[6])!
    let minRelY = args.count > 7 ? Double(args[7])! : 0.0
    let maxRelY = args.count > 8 ? Double(args[8])! : 1.0
    var exact: (Double, Double)? = nil
    var partial: (Double, Double)? = nil
    for obs in recognize(path, langs: langsFromEnv()) {
        guard let cand = obs.topCandidates(1).first else { continue }
        let lower = cand.string.lowercased().trimmingCharacters(in: .whitespacesAndNewlines)
        let midY = 1.0 - Double(obs.boundingBox.midY)
        if midY < minRelY || midY > maxRelY { continue }
        if lower == query && exact == nil {
            exact = (wx + Double(obs.boundingBox.midX) * ww, wy + midY * wh)
        } else if partial == nil, let range = lower.range(of: query) {
            let box = (try? cand.boundingBox(for: range)?.boundingBox) ?? obs.boundingBox
            partial = (wx + Double(box.midX) * ww, wy + (1.0 - Double(box.midY)) * wh)
        }
    }
    if let (x, y) = exact ?? partial { print("\(Int(x.rounded())) \(Int(y.rounded()))"); exit(0) }
    exit(1)

case "find-box":
    // find-box path query -> image pixel box x,y,w,h of the line containing query
    let path = args[1]
    let query = args[2].lowercased()
    let (iw, ih) = imageSize(path)
    for obs in recognize(path, langs: langsFromEnv()) {
        guard let cand = obs.topCandidates(1).first else { continue }
        if cand.string.lowercased().contains(query) {
            let b = obs.boundingBox
            print("\(Int(Double(b.minX) * iw)),\(Int((1.0 - Double(b.maxY)) * ih)),\(Int(Double(b.width) * iw)),\(Int(Double(b.height) * ih))")
            exit(0)
        }
    }
    exit(1)

default:
    exit(64)
}
