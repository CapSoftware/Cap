// inputprobe <pid> <out>: every 0.5 s, whether Core Audio says process <pid> is running audio
// input (kAudioProcessPropertyIsRunningInput, the state behind the menu bar's microphone
// indicator). Writes "<epoch_ms> <0|1>" lines until the process is gone.
import CoreAudio
import Foundation

let pid = pid_t(CommandLine.arguments[1])!
let out = CommandLine.arguments[2]
FileManager.default.createFile(atPath: out, contents: nil)
let handle = FileHandle(forWritingAtPath: out)!

func address(_ selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal,
                               mElement: kAudioObjectPropertyElementMain)
}

func runningInput() -> Int {
    var addr = address(kAudioHardwarePropertyProcessObjectList)
    var size: UInt32 = 0
    guard AudioObjectGetPropertyDataSize(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size) == noErr else { return -1 }
    var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
    guard AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size, &ids) == noErr else { return -1 }
    for id in ids {
        var p = address(kAudioProcessPropertyPID)
        var value: pid_t = 0
        var s = UInt32(MemoryLayout<pid_t>.size)
        guard AudioObjectGetPropertyData(id, &p, 0, nil, &s, &value) == noErr, value == pid else { continue }
        var r = address(kAudioProcessPropertyIsRunningInput)
        var running: UInt32 = 0
        var rs = UInt32(MemoryLayout<UInt32>.size)
        if AudioObjectGetPropertyData(id, &r, 0, nil, &rs, &running) == noErr { return running != 0 ? 1 : 0 }
    }
    return 0
}

while kill(pid, 0) == 0 {
    let ms = Int(Date().timeIntervalSince1970 * 1000)
    handle.write("\(ms) \(runningInput())\n".data(using: .utf8)!)
    usleep(500_000)
}
