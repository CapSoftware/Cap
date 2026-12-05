// anim: a 160x160 borderless window in the top-right corner of the main display that changes colour
// 60 times a second, so the screen is never static and every recorded frame has new content.
import AppKit
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let s = NSScreen.screens.first!.frame
let w = NSWindow(contentRect: NSRect(x: s.maxX - 200, y: s.maxY - 240, width: 160, height: 160),
                 styleMask: [.borderless], backing: .buffered, defer: false)
w.level = .floating
w.title = "probe-anim"
let v = NSView(frame: NSRect(x: 0, y: 0, width: 160, height: 160))
v.wantsLayer = true
w.contentView = v
w.orderFrontRegardless()
var i = 0
let t = Timer(timeInterval: 1.0 / 60.0, repeats: true) { _ in
  i += 1
  v.layer!.backgroundColor = CGColor(red: CGFloat(i % 60) / 60, green: CGFloat((i * 7) % 60) / 60, blue: CGFloat((i * 13) % 60) / 60, alpha: 1)
}
RunLoop.main.add(t, forMode: .common)
print("anim up"); fflush(stdout)
app.run()
