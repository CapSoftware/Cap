// macOS input/inspection driver for the round-3 Notes proofs.
import AppKit
import ApplicationServices
import CoreGraphics
import Foundation
import Vision

let args = Array(CommandLine.arguments.dropFirst())
let source = CGEventSource(stateID: .hidSystemState)
let tap = CGEventTapLocation.cghidEventTap

func ms(_ v: Double) { usleep(UInt32(max(0, v) * 1000)) }
func now() -> Double { Double(DispatchTime.now().uptimeNanoseconds) / 1e6 }

func mouse(_ type: CGEventType, _ x: Double, _ y: Double, clicks: Int64 = 1, flags: CGEventFlags = []) {
    guard let e = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: CGPoint(x: x, y: y), mouseButton: .left) else { return }
    e.setIntegerValueField(.mouseEventClickState, value: clicks)
    e.flags = flags
    e.post(tap: tap)
}

func click(_ x: Double, _ y: Double, count: Int) {
    mouse(.mouseMoved, x, y)
    ms(60)
    for i in 1...count {
        mouse(.leftMouseDown, x, y, clicks: Int64(i))
        ms(30)
        mouse(.leftMouseUp, x, y, clicks: Int64(i))
        ms(45)
    }
}

func drag(_ x1: Double, _ y1: Double, _ x2: Double, _ y2: Double) {
    mouse(.mouseMoved, x1, y1)
    ms(80)
    mouse(.leftMouseDown, x1, y1)
    ms(80)
    let steps = 24
    for i in 1...steps {
        let t = Double(i) / Double(steps)
        mouse(.leftMouseDragged, x1 + (x2 - x1) * t, y1 + (y2 - y1) * t)
        ms(16)
    }
    ms(80)
    mouse(.leftMouseUp, x2, y2)
    ms(80)
}

func flagsFrom(_ names: [String]) -> CGEventFlags {
    var f: CGEventFlags = []
    for n in names {
        switch n {
        case "cmd": f.insert(.maskCommand)
        case "shift": f.insert(.maskShift)
        case "ctrl": f.insert(.maskControl)
        case "opt": f.insert(.maskAlternate)
        case "fn": f.insert(.maskSecondaryFn)
        case "num": f.insert(.maskNumericPad)
        default: break
        }
    }
    return f
}

func key(_ code: CGKeyCode, _ flags: CGEventFlags) {
    if let d = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: true) { d.flags = flags; d.post(tap: tap) }
    ms(25)
    if let u = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: false) { u.flags = flags; u.post(tap: tap) }
    ms(25)
}

func typeText(_ text: String) {
    for unit in text.utf16 {
        var ch = unit
        if let d = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: true) { d.keyboardSetUnicodeString(stringLength: 1, unicodeString: &ch); d.post(tap: tap) }
        ms(12)
        if let u = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: false) { u.keyboardSetUnicodeString(stringLength: 1, unicodeString: &ch); u.post(tap: tap) }
        ms(18)
    }
}

struct Win { let wid: Int; let pid: Int32; let name: String; let layer: Int; let x, y, w, h: Double; let onscreen: Bool }

func windows(onscreenOnly: Bool) -> [Win] {
    let opts: CGWindowListOption = onscreenOnly ? [.optionOnScreenOnly, .excludeDesktopElements] : [.optionAll, .excludeDesktopElements]
    let raw = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]] ?? []
    return raw.map { w in
        let b = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
        func num(_ k: String) -> Double { (b[k] as? Double) ?? Double(b[k] as? Int ?? 0) }
        return Win(wid: w[kCGWindowNumber as String] as? Int ?? 0,
                   pid: Int32(w[kCGWindowOwnerPID as String] as? Int ?? 0),
                   name: w[kCGWindowName as String] as? String ?? "",
                   layer: w[kCGWindowLayer as String] as? Int ?? 0,
                   x: num("X"), y: num("Y"), w: num("Width"), h: num("Height"),
                   onscreen: (w[kCGWindowIsOnscreen as String] as? Bool) ?? false)
    }
}

func axAttr(_ el: AXUIElement, _ a: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(el, a as CFString, &v) == .success ? v : nil
}
func axStr(_ el: AXUIElement, _ a: String) -> String { (axAttr(el, a) as? String) ?? "" }
func axBool(_ el: AXUIElement, _ a: String) -> Bool { (axAttr(el, a) as? Bool) ?? ((axAttr(el, a) as? NSNumber)?.boolValue ?? false) }

func axWindows(_ pid: Int32) -> [AXUIElement] {
    (axAttr(AXUIElementCreateApplication(pid), kAXWindowsAttribute) as? [AXUIElement]) ?? []
}
func axWindow(_ pid: Int32, _ title: String) -> AXUIElement? {
    axWindows(pid).first { axStr($0, kAXTitleAttribute) == title }
}
func focusedTitle(_ pid: Int32) -> String {
    let app = AXUIElementCreateApplication(pid)
    guard let f = axAttr(app, kAXFocusedWindowAttribute) else { return "" }
    return axStr(f as! AXUIElement, kAXTitleAttribute)
}
func frontPid() -> Int32 { NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1 }

// The window named `title` is in front: Cap is the active app, its focused
// (key) window is `title`, and that window is on screen and the topmost
// normal-layer window of any app.
func focusState(_ pid: Int32, _ title: String) -> (Bool, String) {
    let fp = frontPid()
    let ft = focusedTitle(pid)
    let on = windows(onscreenOnly: true)
    let target = on.first { $0.pid == pid && $0.name == title && $0.layer == 0 && $0.w > 200 }
    let topNormal = on.first { $0.layer == 0 && $0.w > 200 && $0.h > 150 }
    let topDesc = topNormal.map { "\($0.pid):\($0.name)" } ?? "none"
    var miniz = false
    if let w = axWindow(pid, title) { miniz = axBool(w, kAXMinimizedAttribute) }
    let ok = fp == pid && ft == title && target != nil && topNormal?.wid == target?.wid && !miniz
    let desc = "front_pid=\(fp == pid ? "cap" : String(fp)) ax_focused=\(ft.isEmpty ? "-" : ft) onscreen=\(target != nil) top=\(topNormal?.pid == pid ? "cap:" + (topNormal?.name ?? "") : topDesc) minimized=\(miniz)"
    return (ok, desc)
}

guard let cmd = args.first else { exit(64) }
switch cmd {
case "click":
    click(Double(args[1])!, Double(args[2])!, count: args.count > 3 ? Int(args[3])! : 1)
case "move":
    mouse(.mouseMoved, Double(args[1])!, Double(args[2])!)
case "drag":
    drag(Double(args[1])!, Double(args[2])!, Double(args[3])!, Double(args[4])!)
case "key":
    key(CGKeyCode(Int(args[1])!), flagsFrom(Array(args.dropFirst(2))))
case "type":
    typeText(args[1])
case "front":
    let a = NSWorkspace.shared.frontmostApplication
    print("\(a?.processIdentifier ?? -1) \(a?.localizedName ?? "")")
case "wins":
    let pid = Int32(args[1])!
    let all = args.count > 2 && args[2] == "all"
    for w in windows(onscreenOnly: !all) where w.pid == pid {
        print("\(w.wid)\t\(w.name)\t\(w.layer)\t\(Int(w.x))\t\(Int(w.y))\t\(Int(w.w))\t\(Int(w.h))\t\(w.onscreen)")
    }
case "space":
    // The active Space id (SkyLight, read only).
    typealias MainConn = @convention(c) () -> Int32
    typealias ActiveSpace = @convention(c) (Int32) -> UInt64
    let h = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_LAZY)
    if let a = dlsym(h, "CGSMainConnectionID"), let b = dlsym(h, "CGSGetActiveSpace") {
        let conn = unsafeBitCast(a, to: MainConn.self)()
        print(unsafeBitCast(b, to: ActiveSpace.self)(conn))
    } else { print("?") }
case "reducemotion":
    print(NSWorkspace.shared.accessibilityDisplayShouldReduceMotion ? "1" : "0")
case "cpu":
    // cpu <pid> <ms> <every_ms>: process CPU % over the window, from task times.
    let pid = Int32(args[1])!
    let span = Double(args[2])!
    func cpuNs() -> UInt64 {
        var info = rusage_info_v2()
        let r = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(pid, RUSAGE_INFO_V2, $0) }
        }
        return r == 0 ? info.ri_user_time + info.ri_system_time : 0
    }
    let t0 = now(), c0 = cpuNs()
    ms(span)
    let t1 = now(), c1 = cpuNs()
    // ri_*_time is in mach absolute time units.
    var tb = mach_timebase_info_data_t()
    mach_timebase_info(&tb)
    let ns = Double(c1 - c0) * Double(tb.numer) / Double(tb.denom)
    print(String(format: "%.1f", ns / ((t1 - t0) * 1e6) * 100))
case "count":
    // count <pid> <title>: on-screen windows with that name.
    let pid = Int32(args[1])!
    print(windows(onscreenOnly: true).filter { $0.pid == pid && $0.name == args[2] && $0.layer == 0 }.count)
case "axwins":
    let pid = Int32(args[1])!
    for w in axWindows(pid) {
        print("\(axStr(w, kAXTitleAttribute))\tmin=\(axBool(w, kAXMinimizedAttribute))\tmain=\(axBool(w, kAXMainAttribute))\tfocused=\(axBool(w, kAXFocusedAttribute))\tfull=\(axBool(w, "AXFullScreen"))")
    }
    print("focused=\(focusedTitle(pid)) front=\(frontPid())")
case "wid":
    // wid <pid> <title> [timeoutMs]: first on-screen window with that name.
    let pid = Int32(args[1])!
    let title = args[2]
    let timeout = args.count > 3 ? Double(args[3])! : 10000
    let start = now()
    while now() - start < timeout {
        if let w = windows(onscreenOnly: true).first(where: { $0.pid == pid && $0.name == title && $0.layer == 0 && $0.w > 200 }) {
            print("\(w.wid) \(Int(w.x)) \(Int(w.y)) \(Int(w.w)) \(Int(w.h))")
            exit(0)
        }
        ms(20)
    }
    print("TIMEOUT")
    exit(1)
case "state":
    let (ok, desc) = focusState(Int32(args[1])!, args[2])
    print("\(ok ? "FOCUSED" : "NOT") \(desc)")
case "waitfocus":
    // waitfocus <pid> <title> <timeoutMs>: ms until the window is in front
    // and stays so for 300 ms, else NOT plus the last state.
    let pid = Int32(args[1])!
    let title = args[2]
    let timeout = Double(args[3])!
    let start = now()
    var firstOk: Double? = nil
    var last = ""
    while now() - start < timeout {
        let (ok, desc) = focusState(pid, title)
        last = desc
        if ok {
            if firstOk == nil { firstOk = now() - start }
            if now() - start - firstOk! >= 300 {
                print("FOCUSED \(Int(firstOk!)) \(desc)")
                exit(0)
            }
        } else {
            firstOk = nil
        }
        ms(15)
    }
    print("NOT \(Int(timeout)) \(last)")
    exit(1)
case "axset":
    // axset <pid> <title> <attr> <0|1>
    let pid = Int32(args[1])!
    guard let w = axWindow(pid, args[2]) else { print("NOWIN"); exit(1) }
    let r = AXUIElementSetAttributeValue(w, args[3] as CFString, (args[4] == "1") as CFBoolean)
    print("axset \(args[3])=\(args[4]) -> \(r.rawValue)")
case "axframe":
    let pid = Int32(args[1])!
    guard let w = axWindow(pid, args[2]) else { print("NOWIN"); exit(1) }
    var p = CGPoint(x: Double(args[3])!, y: Double(args[4])!)
    var s = CGSize(width: Double(args[5])!, height: Double(args[6])!)
    for _ in 0..<2 {
        AXUIElementSetAttributeValue(w, kAXSizeAttribute as CFString, AXValueCreate(.cgSize, &s)!)
        AXUIElementSetAttributeValue(w, kAXPositionAttribute as CFString, AXValueCreate(.cgPoint, &p)!)
        ms(150)
    }
case "axclose":
    let pid = Int32(args[1])!
    guard let w = axWindow(pid, args[2]), let b = axAttr(w, kAXCloseButtonAttribute) else { print("NOCLOSE"); exit(1) }
    let r = AXUIElementPerformAction(b as! AXUIElement, kAXPressAction as CFString)
    print("axclose -> \(r.rawValue)")
case "axraise":
    let pid = Int32(args[1])!
    guard let w = axWindow(pid, args[2]) else { print("NOWIN"); exit(1) }
    AXUIElementPerformAction(w, kAXRaiseAction as CFString)
case "activate":
    // activate <pid>
    NSRunningApplication(processIdentifier: Int32(args[1])!)?.activate(options: [.activateAllWindows])
case "textvalue":
    // textvalue <pid>: the focused window's first text area value (TextEdit).
    let pid = Int32(args[1])!
    let app = AXUIElementCreateApplication(pid)
    func find(_ el: AXUIElement, _ depth: Int) -> String? {
        if depth > 8 { return nil }
        if axStr(el, kAXRoleAttribute) == "AXTextArea" { return axStr(el, kAXValueAttribute) }
        for c in (axAttr(el, kAXChildrenAttribute) as? [AXUIElement]) ?? [] {
            if let v = find(c, depth + 1) { return v }
        }
        return nil
    }
    if let f = axAttr(app, kAXFocusedWindowAttribute), let v = find(f as! AXUIElement, 0) {
        print(v, terminator: "")
    } else { print("NOTEXT"); exit(1) }
case "ocr":
    // ocr <png>: one line per word, "x y w h text" in image pixels, top-left origin.
    guard let img = NSImage(contentsOfFile: args[1]), let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else { exit(2) }
    let W = Double(cg.width), H = Double(cg.height)
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    try? VNImageRequestHandler(cgImage: cg, options: [:]).perform([req])
    for obs in req.results ?? [] {
        guard let top = obs.topCandidates(1).first else { continue }
        let s = top.string
        var idx = s.startIndex
        while idx < s.endIndex {
            while idx < s.endIndex && s[idx] == " " { idx = s.index(after: idx) }
            if idx >= s.endIndex { break }
            var end = idx
            while end < s.endIndex && s[end] != " " { end = s.index(after: end) }
            if let box = try? top.boundingBox(for: idx..<end)?.boundingBox {
                let x = box.minX * W, y = (1 - box.maxY) * H, w = box.width * W, h = box.height * H
                print("\(Int(x)) \(Int(y)) \(Int(w)) \(Int(h)) \(s[idx..<end])")
            }
            idx = end
        }
    }
default:
    exit(64)
}
