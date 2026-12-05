// Independent VideoToolbox probe: encodes 1280x720 frames at 30 fps with
// the hardware H.264 encoder in its own process and logs, per frame, the
// mach host time of the submit, the EncodeFrame call duration and the time
// until the output callback. Usage: vtprobe <log path>
import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox

setvbuf(stdout, nil, _IOLBF, 0)
let path = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "/dev/stdout"
FileManager.default.createFile(atPath: path, contents: nil)
let out = FileHandle(forWritingAtPath: path)!
let lock = NSLock()
func log(_ s: String) {
  lock.lock()
  out.write((s + "\n").data(using: .utf8)!)
  lock.unlock()
}
var tb = mach_timebase_info_data_t()
mach_timebase_info(&tb)
log("timebase \(tb.numer) \(tb.denom)")
log("clock \(mach_absolute_time()) \(Int64(Date().timeIntervalSince1970 * 1e9))")

let width: Int32 = 1280
let height: Int32 = 720
let spec: [CFString: Any] = [
  kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: true
]
var session: VTCompressionSession?
let created = VTCompressionSessionCreate(
  allocator: nil, width: width, height: height, codecType: kCMVideoCodecType_H264,
  encoderSpecification: spec as CFDictionary, imageBufferAttributes: nil,
  compressedDataAllocator: nil, outputCallback: nil, refcon: nil,
  compressionSessionOut: &session)
guard created == noErr, let session else {
  log("unavailable \(created)")
  exit(0)
}
VTSessionSetProperty(session, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
VTSessionSetProperty(
  session, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
VTCompressionSessionPrepareToEncodeFrames(session)
log("ready")

let attrs: [CFString: Any] = [
  kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
  kCVPixelBufferWidthKey: width, kCVPixelBufferHeightKey: height,
  kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any],
]
var pool: CVPixelBufferPool?
CVPixelBufferPoolCreate(nil, nil, attrs as CFDictionary, &pool)

signal(SIGTERM) { _ in exit(0) }
let period = 1.0 / 30.0
var frame: Int64 = 0
let start = Date()
while true {
  var pb: CVPixelBuffer?
  CVPixelBufferPoolCreatePixelBuffer(nil, pool!, &pb)
  if let pb {
    CVPixelBufferLockBaseAddress(pb, [])
    if let y = CVPixelBufferGetBaseAddressOfPlane(pb, 0) {
      let stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 0)
      memset(y, Int32(frame % 200 + 20), stride * 64)
    }
    CVPixelBufferUnlockBaseAddress(pb, [])
    let submitted = mach_absolute_time()
    let n = frame
    let pts = CMTime(value: frame, timescale: 30)
    let status = VTCompressionSessionEncodeFrame(
      session, imageBuffer: pb, presentationTimeStamp: pts, duration: .invalid,
      frameProperties: nil, infoFlagsOut: nil
    ) { status, _, _ in
      let done = mach_absolute_time()
      log("out \(n) \(submitted) \(done - submitted) \(status)")
    }
    let returned = mach_absolute_time()
    log("call \(n) \(submitted) \(returned - submitted) \(status)")
  }
  frame += 1
  let next = start.addingTimeInterval(Double(frame) * period)
  let wait = next.timeIntervalSinceNow
  if wait > 0 { Thread.sleep(forTimeInterval: wait) }
}
