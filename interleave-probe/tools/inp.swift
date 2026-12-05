// inp: synthetic input with event logging for motion measurement.
// Every action appends "<host_time_s> <label> <args...>" to $EVLOG (if set), using the
// mach host clock, so it lines up with rec's frames.csv.
// usage: inp move x y | smove x y [steps] [ms_per_step] | click x y [mods] | rclick x y | dclick x y
//        down x y | up x y | dragto x y [steps] [ms] | key code [mods] | keydown code | keyup code
//        gscroll dx dy steps | mark label | wait ms | pos | url <url>
import Foundation
import CoreGraphics
import QuartzCore
import AppKit

let a = CommandLine.arguments
let src = CGEventSource(stateID: .hidSystemState)
func log(_ s: String) {
  guard let p = ProcessInfo.processInfo.environment["EVLOG"] else { return }
  let line = String(format: "%.6f %.6f ", CACurrentMediaTime(), Date().timeIntervalSince1970) + s + "\n"
  if let h = FileHandle(forWritingAtPath: p) { h.seekToEndOfFile(); h.write(line.data(using: .utf8)!); h.closeFile() }
  else { try? line.write(toFile: p, atomically: true, encoding: .utf8) }
}
func pt(_ i: Int) -> CGPoint { CGPoint(x: Double(a[i])!, y: Double(a[i + 1])!) }
func flags(_ s: String?) -> CGEventFlags {
  var f = CGEventFlags(); guard let s = s else { return f }
  if s.contains("cmd") { f.insert(.maskCommand) }; if s.contains("shift") { f.insert(.maskShift) }
  if s.contains("alt") { f.insert(.maskAlternate) }; if s.contains("ctrl") { f.insert(.maskControl) }
  return f
}
func post(_ t: CGEventType, _ p: CGPoint, _ b: CGMouseButton = .left, _ f: CGEventFlags = [], clicks: Int64 = 1) {
  let e = CGEvent(mouseEventSource: src, mouseType: t, mouseCursorPosition: p, mouseButton: b)!
  e.flags = f; e.setIntegerValueField(.mouseEventClickState, value: clicks); e.post(tap: .cghidEventTap)
}
func us(_ n: UInt32) { usleep(n) }
let label = a.dropFirst().joined(separator: " ")
switch a[1] {
case "pos": print(CGEvent(source: nil)!.location)
case "mark": log(label)
case "wait": usleep(UInt32(a[2])! * 1000)
case "url": log(label); NSWorkspace.shared.open(URL(string: a[2])!)
case "move": log(label); post(.mouseMoved, pt(2))
case "smove":
  let cur = CGEvent(source: nil)!.location; let to = pt(2)
  let n = a.count > 4 ? Int(a[4])! : 30; let ms = a.count > 5 ? UInt32(a[5])! : 16
  log(label)
  for i in 1...n { let t = Double(i) / Double(n); post(.mouseMoved, CGPoint(x: cur.x + (to.x - cur.x) * t, y: cur.y + (to.y - cur.y) * t)); us(ms * 1000) }
  log("smove_end")
case "click":
  let p = pt(2); let f = flags(a.count > 4 ? a[4] : nil)
  post(.mouseMoved, p); us(30000); log(label + " (down)"); post(.leftMouseDown, p, .left, f); us(70000); log("click_up"); post(.leftMouseUp, p, .left, f)
case "rclick": let p = pt(2); post(.mouseMoved, p); us(30000); log(label); post(.rightMouseDown, p, .right); us(60000); post(.rightMouseUp, p, .right)
case "dclick":
  let p = pt(2); post(.mouseMoved, p); us(30000); log(label)
  post(.leftMouseDown, p); post(.leftMouseUp, p); us(80000)
  post(.leftMouseDown, p, .left, [], clicks: 2); post(.leftMouseUp, p, .left, [], clicks: 2)
case "down": let p = pt(2); post(.mouseMoved, p); us(30000); log(label); post(.leftMouseDown, p, .left, flags(a.count > 4 ? a[4] : nil)); us(50000)
case "up": log(label); post(.leftMouseUp, pt(2), .left, flags(a.count > 4 ? a[4] : nil)); us(50000)
case "dragto":
  let cur = CGEvent(source: nil)!.location; let to = pt(2)
  let n = a.count > 4 ? Int(a[4])! : 30; let ms = a.count > 5 ? UInt32(a[5])! : 16
  log(label)
  for i in 1...n { let t = Double(i) / Double(n); post(.leftMouseDragged, CGPoint(x: cur.x + (to.x - cur.x) * t, y: cur.y + (to.y - cur.y) * t), .left, flags(a.count > 6 ? a[6] : nil)); us(ms * 1000) }
  log("dragto_end")
case "key", "keydown", "keyup":
  let code = CGKeyCode(a[2])!; let f = flags(a.count > 3 ? a[3] : nil)
  log(label)
  if a[1] != "keyup" { let d = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: true)!; d.flags = f; d.post(tap: .cghidEventTap) }
  if a[1] == "key" { us(40000) }
  if a[1] != "keydown" { let u = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: false)!; u.flags = f; u.post(tap: .cghidEventTap) }
  // Stay alive 50 ms after the last event, as the mouse down/up do: exiting straight after posting can drop it.
  us(50000)
case "keyseq":
  // keyseq code1 mods1 gap_ms code2 mods2: two key presses from one process, the second key down
  // gap_ms after the first key up (each key is held 20 ms), so the two land well inside 100 ms.
  let c1 = CGKeyCode(a[2])!, f1 = flags(a[3]), gap = UInt32(a[4])!, c2 = CGKeyCode(a[5])!, f2 = flags(a[6])
  log("keyseq first down \(c1)")
  let d1 = CGEvent(keyboardEventSource: src, virtualKey: c1, keyDown: true)!; d1.flags = f1; d1.post(tap: .cghidEventTap)
  us(20000)
  let u1 = CGEvent(keyboardEventSource: src, virtualKey: c1, keyDown: false)!; u1.flags = f1; u1.post(tap: .cghidEventTap)
  us(gap * 1000)
  log("keyseq second down \(c2)")
  let d2 = CGEvent(keyboardEventSource: src, virtualKey: c2, keyDown: true)!; d2.flags = f2; d2.post(tap: .cghidEventTap)
  us(20000)
  let u2 = CGEvent(keyboardEventSource: src, virtualKey: c2, keyDown: false)!; u2.flags = f2; u2.post(tap: .cghidEventTap)
  us(50000)
case "gscroll":
  let dx = Int32(a[2])!, dy = Int32(a[3])!, n = Int(a[4])!
  log(label)
  for i in 0..<n {
    let e = CGEvent(scrollWheelEvent2Source: src, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0)!
    e.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
    e.setIntegerValueField(.scrollWheelEventScrollPhase, value: i == 0 ? 1 : (i == n - 1 ? 4 : 2))
    e.post(tap: .cghidEventTap); us(16000)
  }
  log("gscroll_end")
default: print("?")
}
