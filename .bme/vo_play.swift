// vo_play <device> <mono f32 48 kHz file> <trigger file> <total seconds>: plays a low noise floor to
// that output device from launch, and the file once the trigger file says "start <epoch ms>" (from
// that moment). Built into an app bundle whose id is the screen reader's, which Cap's computer-audio
// tap leaves out, so what it plays reaches only the BlackHole input it targets.
import AudioToolbox
import CoreAudio
import Foundation

let args = CommandLine.arguments
let deviceName = args[1]
let filePath = args[2]
let triggerPath = args[3]
let total = Double(args[4])!
let logPath = ProcessInfo.processInfo.environment["BME_LOG"]
func nowMs() -> Int64 { Int64(Date().timeIntervalSince1970 * 1000) }
func log(_ s: String) {
    guard let p = logPath else { return }
    if !FileManager.default.fileExists(atPath: p) { FileManager.default.createFile(atPath: p, contents: nil) }
    if let h = FileHandle(forWritingAtPath: p) {
        h.seekToEndOfFile(); h.write(("\(nowMs()) " + s + "\n").data(using: .utf8)!); h.closeFile()
    }
}

func deviceId(named name: String) -> AudioObjectID? {
    var a = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyDevices, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var size: UInt32 = 0
    AudioObjectGetPropertyDataSize(AudioObjectID(kAudioObjectSystemObject), &a, 0, nil, &size)
    var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
    AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &a, 0, nil, &size, &ids)
    for id in ids {
        var na = AudioObjectPropertyAddress(mSelector: kAudioObjectPropertyName, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
        var cf: Unmanaged<CFString>?
        var s = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
        if AudioObjectGetPropertyData(id, &na, 0, nil, &s, &cf) == noErr, let v = cf?.takeRetainedValue() as String?, v == name { return id }
    }
    return nil
}

let noiseAmp = Float(ProcessInfo.processInfo.environment["BME_NOISE"] ?? "2.0e-4") ?? 2.0e-4
final class State {
    var samples: [Float] = []
    var cursor = 0
    var playing = false
    var rng: UInt32 = 12345
    var startedFrames = 0
    var pause = 0
}
let state = State()
if let d = FileManager.default.contents(atPath: filePath) {
    state.samples = d.withUnsafeBytes { Array($0.bindMemory(to: Float.self)) }
}
log("loaded \(state.samples.count) samples pid=\(getpid()) bundle=\(Bundle.main.bundleIdentifier ?? "none")")

guard var dev = deviceId(named: deviceName) else { log("no device \(deviceName)"); exit(2) }
var frames: UInt32 = 128
var fa = AudioObjectPropertyAddress(mSelector: kAudioDevicePropertyBufferFrameSize, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
let fst = AudioObjectSetPropertyData(dev, &fa, 0, nil, UInt32(MemoryLayout<UInt32>.size), &frames)
log("buffer frames 128 status \(fst)")
var desc = AudioComponentDescription(componentType: kAudioUnitType_Output, componentSubType: kAudioUnitSubType_HALOutput, componentManufacturer: kAudioUnitManufacturer_Apple, componentFlags: 0, componentFlagsMask: 0)
let comp = AudioComponentFindNext(nil, &desc)!
var unitOpt: AudioUnit?
AudioComponentInstanceNew(comp, &unitOpt)
let unit = unitOpt!
AudioUnitSetProperty(unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0, &dev, UInt32(MemoryLayout<AudioObjectID>.size))
var fmt = AudioStreamBasicDescription(mSampleRate: 48000, mFormatID: kAudioFormatLinearPCM, mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked | kAudioFormatFlagIsNonInterleaved, mBytesPerPacket: 4, mFramesPerPacket: 1, mBytesPerFrame: 4, mChannelsPerFrame: 2, mBitsPerChannel: 32, mReserved: 0)
AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &fmt, UInt32(MemoryLayout<AudioStreamBasicDescription>.size))
var cb = AURenderCallbackStruct(inputProc: { ref, _, _, _, frames, bufs -> OSStatus in
    let st = Unmanaged<State>.fromOpaque(ref).takeUnretainedValue()
    let list = UnsafeMutableAudioBufferListPointer(bufs!)
    let playing = st.playing
    for i in 0..<Int(frames) {
        st.rng = st.rng &* 1664525 &+ 1013904223
        let noise = (Float(st.rng >> 8) / Float(1 << 24) * 2 - 1) * noiseAmp
        var s = noise
        if playing && st.pause > 0 {
            st.pause -= 1
        } else if playing && st.cursor < st.samples.count {
            s += st.samples[st.cursor]
            st.cursor += 1
        }
        for b in list { b.mData!.assumingMemoryBound(to: Float.self)[i] = s }
    }
    return noErr
}, inputProcRefCon: Unmanaged.passUnretained(state).toOpaque())
AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &cb, UInt32(MemoryLayout<AURenderCallbackStruct>.size))
AudioUnitInitialize(unit)
let st = AudioOutputUnitStart(unit)
log("running to \(deviceName) start=\(st)")

let end = Date().addingTimeInterval(total)
var due: Int64? = nil
var shifted = false
while Date() < end {
    if due == nil, let t = try? String(contentsOfFile: triggerPath, encoding: .utf8) {
        for line in t.split(separator: "\n") where line.hasPrefix("start ") {
            due = Int64(line.dropFirst(6).trimmingCharacters(in: .whitespaces))
        }
        if let d = due { log("trigger for \(d)") }
    }
    if let d = due, !state.playing {
        let wait = d - nowMs()
        if wait <= 0 {
            state.playing = true
            log("playing at \(nowMs()) due \(d)")
        } else {
            Thread.sleep(forTimeInterval: min(Double(wait) / 1000.0, 0.002))
            continue
        }
    }
    if state.playing, let t = try? String(contentsOfFile: triggerPath, encoding: .utf8) {
        for line in t.split(separator: "\n") where line.hasPrefix("shift ") && !shifted {
            if let ms = Int(line.dropFirst(6).trimmingCharacters(in: .whitespaces)) {
                if ms > 0 { state.pause = ms * 48 } else { state.cursor += -ms * 48 }
                shifted = true
                log("shift \(ms) ms at cursor \(state.cursor)")
            }
        }
    }
    Thread.sleep(forTimeInterval: 0.01)
}
AudioOutputUnitStop(unit)
log("done cursor=\(state.cursor)")
