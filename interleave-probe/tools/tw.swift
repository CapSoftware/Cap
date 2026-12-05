import AppKit
import WebKit
// tw <html path> x y w h [title] [log path]   (x,y = top-left in global points)
// G's page window. With a log path it also writes, every 100 ms, "<epoch s> scrollY <px>" (the page's
// own window.scrollY), and once loaded "<epoch s> content x y w h" (the web view in global points,
// top-left origin), so the scrolled distance and the content range are known exactly.
let a = CommandLine.arguments
let app = NSApplication.shared
app.setActivationPolicy(.regular)
let logPath: String? = a.count > 7 ? a[7] : nil
func log(_ s: String) {
  guard let p = logPath else { return }
  let line = String(format: "%.6f ", Date().timeIntervalSince1970) + s + "\n"
  if let h = FileHandle(forWritingAtPath: p) { h.seekToEndOfFile(); h.write(line.data(using: .utf8)!); h.closeFile() }
  else { try? line.write(toFile: p, atomically: true, encoding: .utf8) }
}
class D: NSObject, NSApplicationDelegate, NSWindowDelegate {
  var w: NSWindow!
  var wv: WKWebView!
  var last = ""
  func applicationDidFinishLaunching(_ n: Notification) {
    let x = Double(a[2])!, y = Double(a[3])!, wd = Double(a[4])!, h = Double(a[5])!
    let sh = NSScreen.screens[0].frame.height
    w = NSWindow(contentRect: NSRect(x: x, y: sh - y - h, width: wd, height: h), styleMask: [.titled, .closable, .resizable, .miniaturizable], backing: .buffered, defer: false)
    w.title = a.count > 6 ? a[6] : "Parity Test"
    wv = WKWebView(frame: w.contentView!.bounds); wv.autoresizingMask = [.width, .height]
    w.contentView!.addSubview(wv)
    let u = URL(fileURLWithPath: a[1]); wv.loadFileURL(u, allowingReadAccessTo: u.deletingLastPathComponent())
    w.setFrameTopLeftPoint(NSPoint(x: x, y: sh - y))
    w.delegate = self
    w.makeKeyAndOrderFront(nil); app.activate(ignoringOtherApps: true)
    if logPath != nil {
      DispatchQueue.main.asyncAfter(deadline: .now() + 2) { self.content() }
      Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { _ in
        self.wv.evaluateJavaScript("window.scrollY") { v, _ in
          let s = "\(v ?? "nil")"
          if s != self.last { self.last = s; log("scrollY \(s)") }
        }
      }
    }
  }
  func content() {
    let sh = NSScreen.screens[0].frame.height
    let r = wv.window!.convertToScreen(wv.convert(wv.bounds, to: nil))
    log("content \(Int(r.origin.x)) \(Int(sh - r.origin.y - r.size.height)) \(Int(r.size.width)) \(Int(r.size.height))")
    log("frame \(w.frame)")
  }
  func windowWillClose(_ n: Notification) { exit(0) }
}
let d = D(); app.delegate = d; app.run()
