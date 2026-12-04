// paint: log what one app draws on the main display, one line per new frame, at up to 60 fps (ScreenCaptureKit).
// usage: paint <log> <pid> [seconds=3600]       stop early with SIGTERM
// Only the windows of <pid> are captured (everything else is black), so a picker shows up as most of the
// display lighting up and an editor as a large block, while other apps and the fixture never register.
// Each line: "<mach> <unix> PAINT <320 hex chars>" = the capture scaled to 64x40 and averaged into 16x10
// blocks of 8-bit gray. ScreenCaptureKit delivers a frame only when the picture changed, so the log is the
// list of painted frames. analyze.py times the first painted picker and editor frames from it.
import Foundation
import ScreenCaptureKit
import CoreMedia
import CoreVideo
import QuartzCore

let a = CommandLine.arguments
guard a.count >= 3, let pid = Int32(a[2]) else { print("usage: paint <log> <pid> [seconds]"); exit(2) }
let secs = a.count > 3 ? Double(a[3])! : 3600
FileManager.default.createFile(atPath: a[1], contents: nil)
let fh = FileHandle(forWritingAtPath: a[1])!
func now() -> String { String(format: "%.6f %.6f", CACurrentMediaTime(), Date().timeIntervalSince1970) }
func line(_ s: String) { fh.write((s + "\n").data(using: .utf8)!) }
signal(SIGTERM) { _ in exit(0) }

final class Watch: NSObject, SCStreamOutput, SCStreamDelegate {
  let q = DispatchQueue(label: "paint")
  func stream(_ s: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
    guard type == .screen,
          let arr = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
          let raw = arr.first?[.status] as? Int, SCFrameStatus(rawValue: raw) == .complete,
          let pb = CMSampleBufferGetImageBuffer(sb) else { return }
    let t = now()
    CVPixelBufferLockBaseAddress(pb, .readOnly)
    defer { CVPixelBufferUnlockBaseAddress(pb, .readOnly) }
    guard let base = CVPixelBufferGetBaseAddress(pb) else { return }
    let w = CVPixelBufferGetWidth(pb), h = CVPixelBufferGetHeight(pb), row = CVPixelBufferGetBytesPerRow(pb)
    let p = base.assumingMemoryBound(to: UInt8.self)
    var out = ""
    for by in 0..<10 {
      for bx in 0..<16 {
        var sum = 0, n = 0
        for y in (by * h / 10)..<((by + 1) * h / 10) {
          for x in (bx * w / 16)..<((bx + 1) * w / 16) {
            let o = y * row + x * 4  // BGRA
            sum += (Int(p[o + 2]) * 299 + Int(p[o + 1]) * 587 + Int(p[o]) * 114) / 1000
            n += 1
          }
        }
        out += String(format: "%02x", n > 0 ? sum / n : 0)
      }
    }
    line("\(t) PAINT \(out)")
  }
  func stream(_ s: SCStream, didStopWithError e: Error) { line("\(now()) PAINT_ERR \(e)") }
}

let w = Watch()
Task {
  do {
    // All apps, not only those with a window on screen: the harness closes the app's main window, so a
    // freshly launched app has none yet. It can also take a moment to register: retry for 5 s.
    var content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)
    var app = content.applications.first(where: { $0.processID == pid })
    var tries = 0
    while app == nil && tries < 50 {
      try await Task.sleep(nanoseconds: 100_000_000)
      content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)
      app = content.applications.first(where: { $0.processID == pid })
      tries += 1
    }
    guard let display = content.displays.first else { line("\(now()) PAINT_ERR no display"); exit(1) }
    guard let app else { line("\(now()) PAINT_ERR no app with pid \(pid)"); exit(1) }
    let cfg = SCStreamConfiguration()
    cfg.width = 64; cfg.height = 40
    cfg.pixelFormat = kCVPixelFormatType_32BGRA
    cfg.minimumFrameInterval = CMTime(value: 1, timescale: 60)
    cfg.showsCursor = false
    cfg.queueDepth = 6
    let filter = SCContentFilter(display: display, including: [app], exceptingWindows: [])
    let stream = SCStream(filter: filter, configuration: cfg, delegate: w)
    try stream.addStreamOutput(w, type: .screen, sampleHandlerQueue: w.q)
    try await stream.startCapture()
    line("\(now()) PAINT_START")
    try await Task.sleep(nanoseconds: UInt64(secs * 1e9))
    try await stream.stopCapture()
    exit(0)
  } catch { line("\(now()) PAINT_ERR \(error)"); exit(1) }
}
RunLoop.main.run()
