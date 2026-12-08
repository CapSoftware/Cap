// ocr.swift <image>: Vision text, one line per observation, with its box in
// image pixels (origin top left).
import AppKit
import Vision
let url = URL(fileURLWithPath: CommandLine.arguments[1])
guard let image = NSImage(contentsOf: url) else { print("UNREADABLE"); exit(0) }
var rect = CGRect(origin: .zero, size: image.size)
let cg = image.cgImage(forProposedRect: &rect, context: nil, hints: nil)!
let w = Double(cg.width), h = Double(cg.height)
let request = VNRecognizeTextRequest()
request.recognitionLevel = .accurate
request.usesLanguageCorrection = false
try! VNImageRequestHandler(cgImage: cg).perform([request])
print("size \(Int(w))x\(Int(h))")
for observation in request.results ?? [] {
    let b = observation.boundingBox
    let text = observation.topCandidates(1).first?.string ?? ""
    print("\(text) @ x=\(Int(b.minX * w)) y=\(Int((1 - b.maxY) * h)) w=\(Int(b.width * w)) h=\(Int(b.height * h))")
}
