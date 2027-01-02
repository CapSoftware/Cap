import Foundation

extension Engine {
    /// A word and when it was said, in seconds from the start of the audio (10 ms steps).
    public struct Word: Equatable, Codable {
        public let text: String
        public let start: Double
        public let end: Double
    }

    /// A transcript with every word's start and end.
    public struct Transcript {
        public let text: String
        /// Each word of `text` that has letters or digits, in order (words of punctuation alone have no time).
        public let words: [Word]
        public let timing: Timing
        /// CPU seconds spent aligning the words, on top of `timing.total`.
        public let alignSeconds: Double
        /// Why words were left out or kept the coarser 80 ms times of the word timestamp head, worded as transformers
        /// words it (`alignment_error`); nil when every word was placed.
        public let alignmentError: String?
        public let weakAlignment: Bool
    }

    public func transcribe(_ audio: UnsafeBufferPointer<Float>, mode: Mode, language: String) throws -> Transcript {
        if alignment == nil {
            alignment = (try AlignmentHeads(gpu: gpu, model: model), try AlignmentTokenizer(folder: model.folder))
        }
        let mel = model.config.mel
        let limit = Int((mel.max_clip_s - mel.overlap_s) * 16000)
        let chunks = audio.count <= limit ? [audio.indices] : Engine.split(audio, config: mel)
        var out = Timed()
        for range in chunks {
            try autoreleasepool {
                let chunk = Array(audio[range])
                try timeChunk(chunk[...], mode: mode, language: language,
                              offset: range.lowerBound / mel.hop, depth: 0, into: &out)
            }
        }
        return Transcript(text: out.texts.joined(separator: Engine.separator(language)), words: out.words, timing: out.timing,
                          alignSeconds: out.alignSeconds, alignmentError: out.errors.isEmpty ? nil : out.errors.joined(separator: " "),
                          weakAlignment: chunks.count == 1 && out.weakAlignment)
    }

    private struct Timed {
        var texts: [String] = [], words: [Word] = [], errors: [String] = []
        var timing = Timing(), alignSeconds = 0.0
        var weakAlignment = false
    }

    /// One chunk starting `offset` frames into the audio: skipped when silent, split in two at its quietest point near
    /// the middle when the decoder loops or runs out of steps (each half then timed on its own), otherwise aligned.
    private func timeChunk(_ chunk: ArraySlice<Float>, mode: Mode, language: String, offset: Int, depth: Int,
                           into out: inout Timed) throws {
        guard Engine.peakAmplitude(chunk) >= Engine.silencePeakThreshold else { return }
        guard let (heads, tokenizer) = alignment else { throw EngineError.badModel("word timing unavailable") }
        let hop = model.config.mel.hop
        let (text, t, hitCap) = try transcribeChunk(chunk, mode: mode, language: language, heads: heads)
        let tokenTiming = language == "auto" && capNeedsTokenTiming(text)
        // Auto can spell a brief acknowledgement in kana even on an English call.
        // One timed word can represent that sound, but not a whole sentence.
        if tokenTiming && chunk.count > 2 * 16000 {
            throw EngineError.unsupportedTiming
        }
        out.timing.add(t)
        if needsRecovery(chunk, text: text, hitCap: hitCap, depth: depth) {
            let cut = Engine.quietMidpoint(chunk, win: model.config.mel.min_energy_window)
            try timeChunk(chunk[chunk.startIndex..<cut], mode: mode, language: language, offset: offset, depth: depth + 1, into: &out)
            try timeChunk(chunk[cut..<chunk.endIndex], mode: mode, language: language,
                          offset: offset + (cut - chunk.startIndex) / hop, depth: depth + 1, into: &out)
            return
        }
        guard !hitCap && !Engine.hasLoop(text) else { throw EngineError.badModel("decoder failed to finish") }
        let T = chunk.count / hop
        guard !text.isEmpty && T >= 2 else { return }
        let start = Date()
        var weakAlignment = false
        let (timed, error) = WordTimes.align(text: text, tokenizer: tokenizer, heads: heads, T: T, T3: (T + 7) / 8,
                                             weakAlignment: &weakAlignment)
        out.weakAlignment = depth == 0 && weakAlignment
        if tokenTiming && (timed.isEmpty || timed.count > 2 || error != nil) {
            throw EngineError.unsupportedTiming
        }
        func seconds(_ frame: Int) -> Double { (Double((offset + frame) * hop) / 16000 * 100).rounded() / 100 }
        out.words += timed.map { Word(text: $0.text, start: seconds($0.start), end: seconds($0.end)) }
        if let error { out.errors.append(error) }
        out.alignSeconds += Date().timeIntervalSince(start)
        out.texts.append(text)
    }
}
