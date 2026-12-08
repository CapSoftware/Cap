// ocr.swift <image>: Vision text, one line per observation.
import AppKit
import Vision
let url = URL(fileURLWithPath: CommandLine.arguments[1])
guard let image = NSImage(contentsOf: url) else { print("UNREADABLE"); exit(0) }
var rect = CGRect(origin: .zero, size: image.size)
let cg = image.cgImage(forProposedRect: &rect, context: nil, hints: nil)!
let request = VNRecognizeTextRequest()
request.recognitionLevel = .accurate
request.usesLanguageCorrection = false
try! VNImageRequestHandler(cgImage: cg).perform([request])
for observation in request.results ?? [] { print(observation.topCandidates(1).first?.string ?? "") }
