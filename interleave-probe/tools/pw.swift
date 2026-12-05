// pw: perf-watch helpers for the screenshot harness. One binary, several subcommands.
// Every timestamped line is "<mach_s> <wall_s> <event> ...": mach_s is the host clock
// (CACurrentMediaTime, the clock inp and rec120 log), wall_s is Unix time (the clock the
// app's tracing log uses), so the analyser can put all three on one axis.
//
//   pw wall                          print one "mach wall" pair
//   pw clip <log> [ms]               log every NSPasteboard change (count + types), poll every ms (default 2)
//   pw winwatch <pid> <log> [ms]     log windows of <pid> appearing/disappearing/moving (on-screen list), poll every ms (default 4)
//   pw wins <pid>                    print "<onscreen> <total>" window counts for <pid>
//   pw fixture [--front]             full-screen window on every display painted with a coordinate code:
//                                    pixel (x,y) of the display backing store = (x & 255, y & 255, (x>>8)<<4 | (y>>8)),
//                                    drawn in the display's own colour space so no colour matching touches it.
//   pw displays                      print each display: id x y w h (points) scale mirrorOf main
//                                    (mirrorOf 0 = not a mirror; main 1 = the main display)
//   pw grab x y w h out.png          CGWindowListCreateImage of that global rect (points, top-left origin),
//                                    on-screen windows, best resolution, written as PNG; prints "w h" px
import AppKit
import Foundation
import ImageIO
import QuartzCore

let args = CommandLine.arguments
typealias CreateImage = @convention(c) (CGRect, UInt32, UInt32, UInt32) -> Unmanaged<CGImage>?
func now() -> String { String(format: "%.6f %.6f", CACurrentMediaTime(), Date().timeIntervalSince1970) }

final class Out {
  let h: FileHandle
  init(_ path: String) {
    FileManager.default.createFile(atPath: path, contents: nil)
    h = FileHandle(forWritingAtPath: path)!
    h.seekToEndOfFile()
  }
  func line(_ s: String) { h.write((now() + " " + s + "\n").data(using: .utf8)!) }
}

func windows(pid: Int32, onScreenOnly: Bool) -> [[String: Any]] {
  let opts: CGWindowListOption = onScreenOnly ? [.optionOnScreenOnly] : [.optionAll]
  let list = (CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]]) ?? []
  return list.filter { ($0[kCGWindowOwnerPID as String] as? Int32) == pid }
}

func describe(_ w: [String: Any]) -> String {
  let b = w[kCGWindowBounds as String] as? [String: Double] ?? [:]
  let layer = w[kCGWindowLayer as String] as? Int ?? 0
  let alpha = w[kCGWindowAlpha as String] as? Double ?? 1
  let name = (w[kCGWindowName as String] as? String ?? "").replacingOccurrences(of: " ", with: "_")
  return String(format: "x=%.0f y=%.0f w=%.0f h=%.0f layer=%d alpha=%.2f name=%@",
                b["X"] ?? 0, b["Y"] ?? 0, b["Width"] ?? 0, b["Height"] ?? 0, layer, alpha, name)
}

switch args.count > 1 ? args[1] : "" {
case "wall":
  print(now())

case "clip":
  let out = Out(args[2])
  let ms = args.count > 3 ? UInt32(args[3])! : 2
  let pb = NSPasteboard.general
  var last = pb.changeCount
  out.line("CAL clip start count=\(last)")
  signal(SIGTERM) { _ in exit(0) }
  while true {
    let c = pb.changeCount
    if c != last {
      last = c
      let types = (pb.types ?? []).map { $0.rawValue }.joined(separator: ",")
      out.line("clip count=\(c) types=\(types)")
    }
    usleep(ms * 1000)
  }

case "winwatch":
  let pid = Int32(args[2])!
  let out = Out(args[3])
  let ms = args.count > 4 ? UInt32(args[4])! : 4
  var seen: [Int: String] = [:]
  out.line("CAL winwatch start pid=\(pid)")
  signal(SIGTERM) { _ in exit(0) }
  while true {
    var cur: [Int: String] = [:]
    for w in windows(pid: pid, onScreenOnly: true) {
      let id = w[kCGWindowNumber as String] as? Int ?? 0
      let alpha = w[kCGWindowAlpha as String] as? Double ?? 1
      if alpha <= 0.001 { continue }
      cur[id] = describe(w)
    }
    for (id, d) in cur where seen[id] != d {
      out.line((seen[id] == nil ? "win+ " : "win~ ") + "id=\(id) " + d)
    }
    for (id, d) in seen where cur[id] == nil { out.line("win- id=\(id) " + d) }
    seen = cur
    if kill(pid, 0) != 0 { out.line("CAL winwatch pid gone"); exit(0) }
    usleep(ms * 1000)
  }

case "wins":
  let pid = Int32(args[2])!
  print("\(windows(pid: pid, onScreenOnly: true).filter { ($0[kCGWindowAlpha as String] as? Double ?? 1) > 0.001 }.count) \(windows(pid: pid, onScreenOnly: false).count)")

case "displays":
  var ids = [CGDirectDisplayID](repeating: 0, count: 16); var n: UInt32 = 0
  CGGetActiveDisplayList(16, &ids, &n)
  for id in ids.prefix(Int(n)) {
    let b = CGDisplayBounds(id)
    let mode = CGDisplayCopyDisplayMode(id)
    let scale = mode.map { Double($0.pixelWidth) / Double($0.width) } ?? 1
    print(String(format: "%u %.0f %.0f %.0f %.0f %.1f %u %d", id, b.origin.x, b.origin.y, b.width, b.height, scale,
                 CGDisplayMirrorsDisplay(id), CGDisplayIsMain(id) != 0 ? 1 : 0))
  }

case "grab":
  // CGWindowListCreateImage is marked obsolete in the macOS 15 SDK for Swift but still works at runtime
  // (the app's own grab uses the same window server path), so it is looked up by name.
  guard let lib = dlopen("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics", RTLD_NOW),
        let sym = dlsym(lib, "CGWindowListCreateImage") else { print("grab: no CGWindowListCreateImage"); exit(3) }
  let create = unsafeBitCast(sym, to: CreateImage.self)
  let rect = CGRect(x: Double(args[2])!, y: Double(args[3])!, width: Double(args[4])!, height: Double(args[5])!)
  // optionOnScreenOnly = 1, kCGNullWindowID = 0, bestResolution = 1 << 3
  guard let img = create(rect, 1, 0, 1 << 3)?.takeRetainedValue() else { print("grab: nil image"); exit(4) }
  let url = URL(fileURLWithPath: args[6]) as CFURL
  guard let dest = CGImageDestinationCreateWithURL(url, "public.png" as CFString, 1, nil) else { exit(5) }
  CGImageDestinationAddImage(dest, img, nil)
  guard CGImageDestinationFinalize(dest) else { print("grab: write failed"); exit(6) }
  print("\(img.width) \(img.height)")

case "fixture":
  let app = NSApplication.shared
  app.setActivationPolicy(.regular)
  var windowsKeep: [NSWindow] = []
  for screen in NSScreen.screens {
    let id = (screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as! NSNumber).uint32Value
    let scale = screen.backingScaleFactor
    let pw = Int(screen.frame.width * scale), ph = Int(screen.frame.height * scale)
    // Global pixel origin of this display (top-left origin), so codes are unique across displays.
    let gb = CGDisplayBounds(id)
    let ox = Int(gb.origin.x * scale), oy = Int(gb.origin.y * scale)
    var px = [UInt8](repeating: 255, count: pw * ph * 4)
    for y in 0..<ph {
      for x in 0..<pw {
        let gx = x + ox, gy = y + oy, i = (y * pw + x) * 4
        px[i] = UInt8(gx & 255); px[i + 1] = UInt8(gy & 255)
        px[i + 2] = UInt8((((gx >> 8) & 15) << 4) | ((gy >> 8) & 15)); px[i + 3] = 255
      }
    }
    let space = CGDisplayCopyColorSpace(id)
    let provider = CGDataProvider(data: Data(px) as CFData)!
    let img = CGImage(width: pw, height: ph, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: pw * 4,
                      space: space, bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
                      provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)!
    let w = NSWindow(contentRect: screen.frame, styleMask: [.borderless], backing: .buffered, defer: false, screen: screen)
    w.setFrame(screen.frame, display: false)
    w.colorSpace = NSColorSpace(cgColorSpace: space)
    let v = NSView(frame: NSRect(origin: .zero, size: screen.frame.size))
    v.wantsLayer = true
    v.layer!.contents = img
    v.layer!.contentsScale = scale
    v.layer!.magnificationFilter = .nearest
    v.layer!.minificationFilter = .nearest
    // Text band for Capture Text runs: points (40,80)-(840,380) of the main display, black on white.
    if screen == NSScreen.screens.first {
      let band = NSTextField(labelWithString: "The quick brown fox jumps over the lazy dog 0123456789\nCapture text harness line two: Screenshots stay fast\nLine three: reliable, sharp and small files")
      band.font = NSFont.systemFont(ofSize: 26)
      band.textColor = .black
      band.backgroundColor = .white
      band.drawsBackground = true
      band.frame = NSRect(x: 40, y: screen.frame.height - 380, width: 800, height: 300)
      v.addSubview(band)
    }
    w.contentView = v
    w.level = .normal
    w.title = "pw-fixture"
    w.makeKeyAndOrderFront(nil)
    windowsKeep.append(w)
  }
  if args.contains("--front") { app.activate(ignoringOtherApps: true) }
  print("fixture up on \(NSScreen.screens.count) display(s)"); fflush(stdout)
  app.run()

case "hideothers":
  // Hide every regular app's windows (Finder included) except the pids given and Cap itself, so nothing
  // that opened later sits over the fixture. NSRunningApplication.hide needs no extra permission.
  // hide() is refused for processes started over SSH, so each window is also minimized through the
  // Accessibility API (the SSH chain holds Accessibility on the boxes): reversible, and no Apple Events.
  let keep = Set(args.dropFirst(2).compactMap { Int32($0) })
  var hidden: [String] = []
  for running in NSWorkspace.shared.runningApplications where running.activationPolicy == .regular {
    let pid = running.processIdentifier
    let name = running.localizedName ?? ""
    if keep.contains(pid) || pid == getpid() || name == "Cap" || running.isHidden { continue }
    if running.hide() { hidden.append(name); continue }
    let ax = AXUIElementCreateApplication(pid)
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(ax, kAXWindowsAttribute as CFString, &value) == .success,
          let windows = value as? [AXUIElement], !windows.isEmpty else { continue }
    var minimized = 0
    for window in windows where AXUIElementSetAttributeValue(window, kAXMinimizedAttribute as CFString, kCFBooleanTrue) == .success {
      minimized += 1
    }
    if minimized > 0 { hidden.append("\(name) (\(minimized) minimized)") }
  }
  print("hidden: \(hidden.joined(separator: ", "))")

case "snapedges":
  // The lines a picker's edges snap to (7 pt): the main display's edges and centre lines, and the edges
  // and centre lines of every other on-screen window of 48 pt or more (the Dock, the menu bar, widgets).
  // Prints "x v v ..." and "y v v ..." in points; reliab.sh keeps random rects clear of them.
  var xs: Set<Int> = [], ys: Set<Int> = []
  if let screen = NSScreen.screens.first {
    let f = screen.frame
    for v in [0, f.width / 2, f.width] { xs.insert(Int(v.rounded())) }
    for v in [0, f.height / 2, f.height] { ys.insert(Int(v.rounded())) }
    // The work area (below the menu bar, above the Dock) is a snap target too, centre lines included.
    let v = screen.visibleFrame
    let top = f.height - (v.origin.y + v.height), bottom = f.height - v.origin.y
    for x in [v.origin.x, v.origin.x + v.width / 2, v.origin.x + v.width] { xs.insert(Int(x.rounded())) }
    for y in [top, (top + bottom) / 2, bottom] { ys.insert(Int(y.rounded())) }
  }
  let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
  for w in list {
    guard let b = w[kCGWindowBounds as String] as? [String: Double],
          let x = b["X"], let y = b["Y"], let ww = b["Width"], let hh = b["Height"],
          ww >= 48, hh >= 48 else { continue }
    for v in [x, x + ww / 2, x + ww] { xs.insert(Int(v.rounded())) }
    for v in [y, y + hh / 2, y + hh] { ys.insert(Int(v.rounded())) }
  }
  print("x " + xs.sorted().map(String.init).joined(separator: " "))
  print("y " + ys.sorted().map(String.init).joined(separator: " "))

default:
  print("usage: pw wall | clip <log> [ms] | winwatch <pid> <log> [ms] | wins <pid> | displays | fixture [--front] | hideothers [keep pids] | snapedges")
  exit(2)
}
