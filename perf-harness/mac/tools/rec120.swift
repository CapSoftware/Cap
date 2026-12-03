// rec: record a screen region at up to 60 fps with ScreenCaptureKit.
// usage: rec <out.mov> <x> <y> <w> <h> <seconds> [--no-cursor]
//   x y w h in global points (top-left origin, main display). 1 pt = 1 px on a 1x display.
// Writes <out.mov> (H.264, variable frame rate, real capture timestamps) and
// <out.mov>.frames.csv with one row per delivered frame: idx,host_time_s,status
// host_time_s uses the mach host clock (same clock as CACurrentMediaTime), so input
// events logged by `inp` can be aligned with frames.
import Foundation
import ScreenCaptureKit
import AVFoundation
import CoreMedia

let a = CommandLine.arguments
guard a.count >= 7 else { print("usage: rec out.mov x y w h seconds [--no-cursor]"); exit(2) }
let outURL = URL(fileURLWithPath: a[1])
let rx = Double(a[2])!, ry = Double(a[3])!, rw = Double(a[4])!, rh = Double(a[5])!
let secs = Double(a[6])!
let cursor = !a.contains("--no-cursor")
try? FileManager.default.removeItem(at: outURL)

final class Rec: NSObject, SCStreamOutput, SCStreamDelegate {
  var writer: AVAssetWriter!
  var input: AVAssetWriterInput!
  var adaptor: AVAssetWriterInputPixelBufferAdaptor!
  var started = false
  var lines: [String] = ["idx,host_time_s,status"]
  var idx = 0
  var lastPTS = CMTime.invalid
  let q = DispatchQueue(label: "rec")
  func stream(_ s: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
    guard type == .screen, sb.isValid else { return }
    let pts = CMSampleBufferGetPresentationTimeStamp(sb)
    var status = -1
    if let arr = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
       let st = arr.first?[.status] as? Int { status = st }
    // status 0 = complete (new content), 1 = idle (no change)
    guard status == SCFrameStatus.complete.rawValue, let pb = CMSampleBufferGetImageBuffer(sb) else {
      lines.append("-,\(String(format: "%.6f", pts.seconds)),\(status)"); return
    }
    if !started { writer.startSession(atSourceTime: pts); started = true }
    if lastPTS.isValid && pts <= lastPTS { return }
    if input.isReadyForMoreMediaData {
      adaptor.append(pb, withPresentationTime: pts)
      lines.append("\(idx),\(String(format: "%.6f", pts.seconds)),\(status)"); idx += 1; lastPTS = pts
    } else {
      lines.append("drop,\(String(format: "%.6f", pts.seconds)),\(status)")
    }
  }
  func stream(_ s: SCStream, didStopWithError e: Error) { FileHandle.standardError.write("stream error \(e)\n".data(using: .utf8)!) }
}

let r = Rec()
let sem = DispatchSemaphore(value: 0)
Task {
  do {
    let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
    guard let display = content.displays.first(where: { $0.frame.contains(CGPoint(x: rx + 1, y: ry + 1)) }) ?? content.displays.first else { print("no display"); exit(1) }
    let filter = SCContentFilter(display: display, excludingWindows: [])
    let cfg = SCStreamConfiguration()
    let local = CGRect(x: rx - display.frame.minX, y: ry - display.frame.minY, width: rw, height: rh)
    cfg.sourceRect = local
    let scale = Double(filter.pointPixelScale)
    cfg.width = Int(rw * scale); cfg.height = Int(rh * scale)
    cfg.minimumFrameInterval = CMTime(value: 1, timescale: 120)
    cfg.queueDepth = 8
    cfg.showsCursor = cursor
    cfg.pixelFormat = kCVPixelFormatType_32BGRA
    cfg.colorSpaceName = CGColorSpace.sRGB
    r.writer = try AVAssetWriter(outputURL: outURL, fileType: .mov)
    let bitrate = max(8_000_000, Int(rw * scale * rh * scale * 60 * 0.2))
    r.input = AVAssetWriterInput(mediaType: .video, outputSettings: [
      AVVideoCodecKey: AVVideoCodecType.h264,
      AVVideoWidthKey: cfg.width, AVVideoHeightKey: cfg.height,
      AVVideoCompressionPropertiesKey: [AVVideoAverageBitRateKey: bitrate, AVVideoExpectedSourceFrameRateKey: 60, AVVideoMaxKeyFrameIntervalKey: 60],
    ])
    r.input.expectsMediaDataInRealTime = true
    r.adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: r.input, sourcePixelBufferAttributes: nil)
    r.writer.add(r.input)
    r.writer.startWriting()
    let stream = SCStream(filter: filter, configuration: cfg, delegate: r)
    try stream.addStreamOutput(r, type: .screen, sampleHandlerQueue: r.q)
    try await stream.startCapture()
    let t0 = CACurrentMediaTime()
    print(String(format: "REC_START host=%.6f", t0)); fflush(stdout)
    let stopFile = outURL.path + ".stop"
    while CACurrentMediaTime() - t0 < secs && !FileManager.default.fileExists(atPath: stopFile) { try await Task.sleep(nanoseconds: 20_000_000) }
    try? FileManager.default.removeItem(atPath: stopFile)
    try await stream.stopCapture()
    r.q.sync {}
    r.input.markAsFinished()
    await r.writer.finishWriting()
    try r.lines.joined(separator: "\n").appending("\n").write(toFile: outURL.path + ".frames.csv", atomically: true, encoding: .utf8)
    print("REC_DONE frames=\(r.idx) status=\(r.writer.status.rawValue)")
  } catch { print("REC_ERR \(error)"); exit(1) }
  sem.signal()
}
sem.wait()
