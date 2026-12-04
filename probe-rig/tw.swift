import AppKit
import WebKit
// tw <html path> x y w h [title]   (x,y = top-left in global points)
let a = CommandLine.arguments
let app = NSApplication.shared
app.setActivationPolicy(.regular)
class D: NSObject, NSApplicationDelegate, NSWindowDelegate {
  var w: NSWindow!
  func applicationDidFinishLaunching(_ n: Notification) {
    let x = Double(a[2])!, y = Double(a[3])!, wd = Double(a[4])!, h = Double(a[5])!
    let sh = NSScreen.screens[0].frame.height
    w = NSWindow(contentRect: NSRect(x: x, y: sh - y - h, width: wd, height: h), styleMask: [.titled, .closable, .resizable, .miniaturizable], backing: .buffered, defer: false)
    w.title = a.count > 6 ? a[6] : "Parity Test"
    let wv = WKWebView(frame: w.contentView!.bounds); wv.autoresizingMask = [.width, .height]
    w.contentView!.addSubview(wv)
    let u = URL(fileURLWithPath: a[1]); wv.loadFileURL(u, allowingReadAccessTo: u.deletingLastPathComponent())
    w.setFrameTopLeftPoint(NSPoint(x: x, y: sh - y))
    w.delegate = self
    w.makeKeyAndOrderFront(nil); app.activate(ignoringOtherApps: true)
  }
  func windowWillClose(_ n: Notification) { exit(0) }
}
let d = D(); app.delegate = d; app.run()
