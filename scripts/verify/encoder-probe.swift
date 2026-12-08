// Independent client of the machine's video encoder for the real-capture
// recording oracle (crates/verify/tests/recording.rs, ENCODER_PROBE_ENV).
//
// Encodes a small picture with the hardware H.264 encoder, in its own
// process, 20 times a second for as long as it runs, and logs every encode
// that took over 50 ms from submission to its output (or to the return of
// the submit call) as `slow <submitted> <done>` in mach host ticks, the
// clock the oracle's truth uses. On runner VMs the encoder service stalls
// for every client at once: a stall here that covers a run of missing
// pictures shows the machine, not Cap, held them.
//
// Usage: encoder-probe <log path>
import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox

let path = CommandLine.arguments[1]
FileManager.default.createFile(atPath: path, contents: nil)
guard let out = FileHandle(forWritingAtPath: path) else { exit(1) }
let lock = NSLock()
@Sendable func log(_ line: String) {
  lock.lock()
  out.write((line + "\n").data(using: .utf8)!)
  lock.unlock()
}

let width: Int32 = 640
let height: Int32 = 360
let spec: [CFString: Any] = [
  kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: true
]
var created: VTCompressionSession?
let status = VTCompressionSessionCreate(
  allocator: nil, width: width, height: height, codecType: kCMVideoCodecType_H264,
  encoderSpecification: spec as CFDictionary, imageBufferAttributes: nil,
  compressedDataAllocator: nil, outputCallback: nil, refcon: nil,
  compressionSessionOut: &created)
guard status == noErr, let session = created else {
  log("unavailable \(status)")
  exit(0)
}
VTSessionSetProperty(session, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
VTSessionSetProperty(
  session, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
VTCompressionSessionPrepareToEncodeFrames(session)

let attributes: [CFString: Any] = [
  kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
  kCVPixelBufferWidthKey: width, kCVPixelBufferHeightKey: height,
  kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any],
]
var pool: CVPixelBufferPool?
CVPixelBufferPoolCreate(nil, nil, attributes as CFDictionary, &pool)
guard let pool else {
  log("unavailable pool")
  exit(0)
}

var timebase = mach_timebase_info_data_t()
mach_timebase_info(&timebase)
let slowTicks = UInt64(50_000_000) * UInt64(timebase.denom) / UInt64(timebase.numer)
@Sendable func slow(_ submitted: UInt64, _ done: UInt64) {
  if done - submitted > slowTicks { log("slow \(submitted) \(done)") }
}

log("ready")
let period = 1.0 / 20.0
let start = Date()
var frame: Int64 = 0
while true {
  var buffer: CVPixelBuffer?
  CVPixelBufferPoolCreatePixelBuffer(nil, pool, &buffer)
  if let buffer {
    CVPixelBufferLockBaseAddress(buffer, [])
    if let luma = CVPixelBufferGetBaseAddressOfPlane(buffer, 0) {
      memset(luma, Int32(frame % 200 + 20), CVPixelBufferGetBytesPerRowOfPlane(buffer, 0) * 32)
    }
    CVPixelBufferUnlockBaseAddress(buffer, [])
    let submitted = mach_absolute_time()
    VTCompressionSessionEncodeFrame(
      session, imageBuffer: buffer, presentationTimeStamp: CMTime(value: frame, timescale: 20),
      duration: .invalid, frameProperties: nil, infoFlagsOut: nil
    ) { _, _, _ in slow(submitted, mach_absolute_time()) }
    slow(submitted, mach_absolute_time())
  }
  frame += 1
  let wait = start.addingTimeInterval(Double(frame) * period).timeIntervalSinceNow
  if wait > 0 { Thread.sleep(forTimeInterval: wait) }
}
