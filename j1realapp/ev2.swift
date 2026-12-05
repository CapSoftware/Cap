import CoreGraphics
import Foundation
// ev2: synthetic input + window listing for the editor audit.
// OWNER env = process name to list (default "Cap").
// ev2 click x y [mods] | rclick x y | dclick x y | down x y [mods] | up x y [mods] | move x y
// ev2 drag x1 y1 x2 y2 [mods] [steps] | key <code> [mods] | kdown <code> [mods] | kup <code> [mods]
// ev2 hold x y ms | scroll dy [mods] | wins | bounds
// mods: s=shift a=alt c=cmd t=ctrl
let a = CommandLine.arguments
let owner = ProcessInfo.processInfo.environment["OWNER"] ?? "Cap"
let hid = CGEventSource(stateID: .hidSystemState)
func post(_ e: CGEvent?) { e?.post(tap: .cghidEventTap); usleep(12000) }
func flags(_ s: String?) -> CGEventFlags {
  var f: CGEventFlags = []
  for c in (s ?? "") { switch c { case "s": f.insert(.maskShift); case "a": f.insert(.maskAlternate); case "c": f.insert(.maskCommand); case "t": f.insert(.maskControl); default: break } }
  return f
}
func pt(_ i: Int) -> CGPoint { CGPoint(x: Double(a[i])!, y: Double(a[i + 1])!) }
func mouse(_ t: CGEventType, _ p: CGPoint, _ b: CGMouseButton = .left, _ f: CGEventFlags = [], clicks: Int64 = 1) {
  let e = CGEvent(mouseEventSource: hid, mouseType: t, mouseCursorPosition: p, mouseButton: b)
  e?.flags = f; e?.setIntegerValueField(.mouseEventClickState, value: clicks); post(e)
  if t == .leftMouseUp || t == .rightMouseUp { usleep(200_000) }
}
func listWins(all: Bool) {
  let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
  for w in list where (w[kCGWindowOwnerName as String] as? String) == owner {
    let layer = w[kCGWindowLayer as String] as? Int ?? 0
    if !all && layer != 0 { continue }
    let b = w[kCGWindowBounds as String] as! [String: Double]
    let name = w[kCGWindowName as String] as? String ?? ""
    let num = w[kCGWindowNumber as String] as? Int ?? 0
    let alpha = w[kCGWindowAlpha as String] as? Double ?? 1
    print(num, layer, Int(b["X"]!), Int(b["Y"]!), Int(b["Width"]!), Int(b["Height"]!), String(format: "%.2f", alpha), "'\(name)'")
  }
}
switch a[1] {
case "wins": listWins(all: true)
case "bounds": listWins(all: false)
case "move": mouse(.mouseMoved, pt(2))
case "click":
  let p = pt(2); let f = flags(a.count > 4 ? a[4] : nil)
  mouse(.mouseMoved, p); mouse(.leftMouseDown, p, .left, f); mouse(.leftMouseUp, p, .left, f)
case "dclick":
  let p = pt(2); mouse(.mouseMoved, p)
  mouse(.leftMouseDown, p, .left, [], clicks: 1); mouse(.leftMouseUp, p, .left, [], clicks: 1)
  mouse(.leftMouseDown, p, .left, [], clicks: 2); mouse(.leftMouseUp, p, .left, [], clicks: 2)
case "rclick":
  let p = pt(2); mouse(.mouseMoved, p); mouse(.rightMouseDown, p, .right); mouse(.rightMouseUp, p, .right)
case "dmove": mouse(.leftMouseDragged, pt(2), .left, flags(a.count > 4 ? a[4] : nil))
case "path": // path x0 y0 dx dy n zig ms [mods] : down, n dragged steps (+zig on odd steps), keep button down (no up)
  let p0 = pt(2); let dx = Double(a[4])!, dy = Double(a[5])!, n = Int(a[6])!, zig = Double(a[7])!, ms = UInt32(a[8])!; let pf = flags(a.count > 9 ? a[9] : nil)
  mouse(.mouseMoved, p0, .left, pf); mouse(.leftMouseDown, p0, .left, pf)
  for i in 1...n { mouse(.leftMouseDragged, CGPoint(x: p0.x + dx * Double(i), y: p0.y + dy * Double(i) + (i % 2 == 1 ? zig : 0)), .left, pf); usleep(ms * 1000) }
case "down": let p = pt(2); mouse(.mouseMoved, p); mouse(.leftMouseDown, p, .left, flags(a.count > 4 ? a[4] : nil))
case "up": mouse(.leftMouseUp, pt(2), .left, flags(a.count > 4 ? a[4] : nil))
case "drag":
  let p1 = pt(2), p2 = pt(4); let f = flags(a.count > 6 ? a[6] : nil); let n = a.count > 7 ? Int(a[7])! : 24
  mouse(.mouseMoved, p1); mouse(.leftMouseDown, p1, .left, f)
  for i in 1...n { let t = Double(i) / Double(n)
    mouse(.leftMouseDragged, CGPoint(x: p1.x + (p2.x - p1.x) * t, y: p1.y + (p2.y - p1.y) * t), .left, f); usleep(12000) }
  mouse(.leftMouseUp, p2, .left, f)
case "key", "kdown", "kup":
  let k = CGKeyCode(Int(a[2])!); let f = flags(a.count > 3 ? a[3] : nil)
  if a[1] != "kup" { let d = CGEvent(keyboardEventSource: nil, virtualKey: k, keyDown: true); d?.flags = f; post(d) }
  if a[1] != "kdown" { let u = CGEvent(keyboardEventSource: nil, virtualKey: k, keyDown: false); u?.flags = f; post(u) }
case "hold":
  let p = pt(2); mouse(.mouseMoved, p); mouse(.leftMouseDown, p); usleep(UInt32(Int(a[4])! * 1000)); mouse(.leftMouseUp, p)
case "scroll":
  let e = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: Int32(a[2])!, wheel2: 0, wheel3: 0)
  e?.flags = flags(a.count > 3 ? a[3] : nil); post(e)
case "type":
  for ch in a[2].utf16 { var c = ch
    let d = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true); d?.keyboardSetUnicodeString(stringLength: 1, unicodeString: &c); post(d)
    let u = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: false); u?.keyboardSetUnicodeString(stringLength: 1, unicodeString: &c); post(u) }
default: print("unknown")
}
