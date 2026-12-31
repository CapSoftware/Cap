import Foundation

/// Word times from the two heads' outputs, on the CPU, as transformers' `CohereAsrV2Processor.align_word_timestamps`
/// computes them for one chunk: the transcript's words get their CTC labels (the head's own tokenizer), the labels
/// are force-aligned on the word timestamp head's frames (torchaudio's `forced_align`, ported exactly, ties included),
/// and a dynamic program then moves each word's start and end to the word boundary head's best 10 ms frames near them.
enum WordTimes {
    /// One chunk's words: (text, start frame, end frame) on the spectrogram frames (10 ms), and what went wrong, if
    /// anything (as transformers' `alignment_error`).
    static func align(text: String, tokenizer: AlignmentTokenizer, heads: AlignmentHeads, T: Int, T3: Int,
                      weakAlignment: inout Bool)
        -> (words: [(text: String, start: Int, end: Int)], error: String?)
    {
        let cfg = heads.config
        let words = splitWords(text).map { ($0, tokenizer.labels($0)) }
        let labels = words.flatMap(\.1)
        if labels.isEmpty { return ([], nil) }
        let repeats = zip(labels, labels.dropFirst()).filter { $0 == $1 }.count
        // a frame per label, and one between repeated labels; for faster speech, each frame is split in two
        guard let split = [1, 2].first(where: { T3 * $0 >= labels.count + repeats }) else {
            return ([], "\(T3) frames are too few for \(labels.count) CTC labels with \(repeats) adjacent repeats, even with each frame split in two.")
        }

        // log-probabilities of just the classes aligned (the labels and the blank), per frame
        var classes = Array(Set(labels)).sorted()
        classes.append(cfg.blank)
        let column = Dictionary(uniqueKeysWithValues: classes.enumerated().map { ($1, $0) })
        let nc = classes.count, frames = T3 * split
        var lp = [Float](repeating: 0, count: frames * nc)
        let logits = heads.logits.contents().assumingMemoryBound(to: Float.self)
        let lse = heads.lse.contents().assumingMemoryBound(to: Float.self)
        for t in 0..<T3 {
            let row = logits + t * cfg.classes
            for (j, c) in classes.enumerated() {
                let v = row[c] - lse[t]
                guard v.isFinite else { return ([], "non-finite alignment score") }
                for s in 0..<split { lp[(t * split + s) * nc + j] = v }
            }
        }
        let path = forcedAlign(lp, frames: frames, classes: nc, targets: labels.map { column[$0]! }, blank: nc - 1)
        let step = cfg.subsampling / split
        var spans = mergeTokens(path, blank: nc - 1).map { ($0.start * step, $0.end * step) }[...]

        guard spans.count == labels.count else { return ([], "missing token alignment") }

        // each word: its first label's start and its last label's end (words without labels, such as punctuation, are left out)
        var wordSpans: [(text: String, start: Int, end: Int)] = []
        for (word, wordLabels) in words where !wordLabels.isEmpty {
            let first = spans.first!
            spans = spans.dropFirst(wordLabels.count - 1)
            wordSpans.append((word, first.0, spans.first!.1))
            spans = spans.dropFirst()
        }
        // the head's last frame can pass the end of the audio
        let ctcTimed = wordSpans.map { ($0.text, $0.start, min($0.end, T)) }

        // log-sigmoid scores of a word starting and ending at each spectrogram frame, plus a repeated last position
        // where the last word can end
        let bounds = heads.bounds.contents().assumingMemoryBound(to: Float.self)
        var startScores = [Double](repeating: 0, count: T + 1), endScores = startScores
        for f in 0..<T {
            startScores[f] = logSigmoid(Double(bounds[2 * f]))
            endScores[f] = logSigmoid(Double(bounds[2 * f + 1]))
        }
        startScores[T] = startScores[T - 1]
        endScores[T] = endScores[T - 1]
        guard let placed = placeWordBoundaries(start: startScores, end: endScores, anchors: wordSpans.map { ($0.start, $0.end) },
                                               window: Double(cfg.window), penalty: cfg.penalty, minDuration: cfg.min_duration)
        else {
            // no placement keeps every word long enough within its window (as in very fast speech): keep the CTC times
            return (ctcTimed, "Infeasible word boundary placement: \(wordSpans.count) words in \(T) spectrogram frames with "
                + "`word_boundary_min_duration_frames=\(cfg.min_duration)` and `word_boundary_window_frames=\(cfg.window)`; "
                + "the words keep the word timestamp head's times.")
        }
        // Forced alignment assigns every label a frame even on noise. Only flag a phrase
        // when neither head finds convincing evidence, leaving short replies alone.
        if wordSpans.count >= 4 && !startScores.contains(where: { $0 >= -0.5 })
            && !endScores.contains(where: { $0 >= -0.5 }) {
            var labels = 0, aboveBlank = 0
            for f in path.indices where path[f] != nc - 1 {
                labels += 1
                if lp[f * nc + path[f]] > lp[f * nc + nc - 1] { aboveBlank += 1 }
            }
            weakAlignment = aboveBlank * 10 < labels * 9
        }
        return (zip(wordSpans, placed).map { ($0.text, $1.0, $1.1) }, nil)
    }

    /// The words to time, as transformers splits the tokenizer's normalized text: at every space (tabs and line breaks
    /// count), each word keeping its punctuation. The tokenizer's normalizer (SentencePiece's nmt_nfkc map) is taken as
    /// NFKC; on 7,860 LibriSpeech transcripts this gives transformers' words and labels exactly.
    static func splitWords(_ text: String) -> [String] {
        text.precomposedStringWithCompatibilityMapping.split(whereSeparator: \.isWhitespace).map(String.init)
    }

    static func logSigmoid(_ x: Double) -> Double { min(x, 0) - log1p(exp(-abs(x))) }

    /// torchaudio's `forced_align` (CPU): the most likely CTC path of `targets` through `lp` [frames, classes] (log
    /// probabilities), as the class of each frame. Ties go the way torchaudio's go. Needs frames >= labels + repeats.
    static func forcedAlign(_ lp: [Float], frames T: Int, classes C: Int, targets: [Int], blank: Int) -> [Int] {
        let L = targets.count, S = 2 * L + 1
        var alphas = [[Float]](repeating: [Float](repeating: -.infinity, count: S), count: 2)
        var back = [Int8](repeating: -1, count: T * S)
        var R = 0
        for i in 1..<max(L, 1) where targets[i] == targets[i - 1] { R += 1 }
        var start = T - (L + R) > 0 ? 0 : 1
        var end = S == 1 ? 1 : 2
        for i in start..<end {
            alphas[0][i] = lp[i % 2 == 0 ? blank : targets[i / 2]]
        }
        for t in 1..<T {
            if T - t <= L + R {
                if start % 2 == 1 && targets[start / 2] != targets[start / 2 + 1] { start += 1 }
                start += 1
            }
            if t <= L + R {
                if end % 2 == 0 && end < 2 * L && targets[end / 2 - 1] != targets[end / 2] { end += 1 }
                end += 1
            }
            var startLoop = start
            let cur = t % 2, prev = 1 - cur
            for j in 0..<S { alphas[cur][j] = -.infinity }
            let row = t * C
            if start == 0 {
                alphas[cur][0] = alphas[prev][0] + lp[row + blank]
                back[t * S] = 0
                startLoop += 1
            }
            if startLoop < end {
                for i in startLoop..<end {
                    let x0 = alphas[prev][i], x1 = alphas[prev][i - 1]
                    var x2 = -Float.infinity
                    let label = i % 2 == 0 ? blank : targets[i / 2]
                    // in CTC, the optional blank between two same labels is not allowed
                    if i % 2 != 0 && i != 1 && targets[i / 2] != targets[i / 2 - 1] { x2 = alphas[prev][i - 2] }
                    let result: Float
                    if x2 > x1 && x2 > x0 {
                        result = x2; back[t * S + i] = 2
                    } else if x1 > x0 && x1 > x2 {
                        result = x1; back[t * S + i] = 1
                    } else {
                        result = x0; back[t * S + i] = 0
                    }
                    alphas[cur][i] = result + lp[row + label]
                }
            }
        }
        let last = (T - 1) % 2
        var state = S > 1 && alphas[last][S - 1] > alphas[last][S - 2] ? S - 1 : S - 2
        if S == 1 { state = 0 }
        var path = [Int](repeating: blank, count: T)
        for t in stride(from: T - 1, through: 0, by: -1) {
            guard (0..<S).contains(state), t == 0 || back[t * S + state] >= 0 else { return [] }
            path[t] = state % 2 == 0 ? blank : targets[state / 2]
            state -= Int(back[t * S + state])
        }
        return path
    }

    /// torchaudio's `merge_tokens`: the [start, end) frames of each run of one label, blanks left out.
    static func mergeTokens(_ path: [Int], blank: Int) -> [(start: Int, end: Int)] {
        var spans: [(Int, Int)] = []
        var i = 0
        while i < path.count {
            var j = i + 1
            while j < path.count && path[j] == path[i] { j += 1 }
            if path[i] != blank { spans.append((i, j)) }
            i = j
        }
        return spans
    }

    /// transformers' `_place_word_boundaries`: places every word's start and end, start_1 < end_1 <= start_2 < ..., each
    /// word at least `minDuration` frames long and each boundary within `window` frames of its anchor, maximizing the
    /// boundary scores minus `penalty` per frame away from the anchors. nil if no placement fits.
    static func placeWordBoundaries(start startScores: [Double], end endScores: [Double], anchors: [(Int, Int)],
                                    window: Double, penalty: Double, minDuration: Int) -> [(Int, Int)]? {
        if anchors.isEmpty { return [] }
        let positions = startScores.count, unreachable = -1e18
        var prevStart = 0
        var prevValues: [Double] = [], prevBest: [Double] = [], prevBestIndex: [Int] = []
        var backpointers: [(start: Int, index: [Int])?] = []
        for boundary in 0..<(2 * anchors.count) {
            let anchor = Double(boundary % 2 == 0 ? anchors[boundary / 2].0 : anchors[boundary / 2].1)
            let low = Int(max(0, (anchor - window).rounded(.down)))
            let high = Int(min(Double(positions - 1), (anchor + window).rounded(.up)))
            if low > high { return nil }
            let source = boundary % 2 == 0 ? startScores : endScores
            var values = (low...high).map { source[$0] - penalty * abs(Double($0) - anchor) }
            if boundary == 0 {
                backpointers.append(nil)
            } else {
                // an end comes at least `minDuration` frames after its start, a start no earlier than the previous end
                let gap = boundary % 2 == 1 ? minDuration : 0
                var index = [Int](repeating: 0, count: values.count)
                for k in 0..<values.count {
                    let latest = min(low + k - gap, prevStart + prevValues.count - 1) - prevStart
                    let best = latest >= 0 ? prevBest[latest] : unreachable
                    values[k] = best > unreachable / 2 ? values[k] + best : unreachable
                    index[k] = latest >= 0 ? prevBestIndex[latest] : 0
                }
                backpointers.append((prevStart, index))
            }
            guard let peak = values.max(), peak.isFinite, peak >= unreachable / 2 else { return nil }
            prevStart = low
            prevValues = values
            // running maxima, and among equal running maxima the latest position
            prevBest = values
            prevBestIndex = Array(0..<values.count)
            for k in 1..<max(values.count, 1) {
                if prevBest[k - 1] > prevBest[k] { prevBest[k] = prevBest[k - 1] }
            }
            for k in 0..<values.count {
                let own = values[k] >= prevBest[k] ? k : 0
                prevBestIndex[k] = k == 0 ? own : max(prevBestIndex[k - 1], own)
            }
        }
        guard let best = prevValues.max(), best.isFinite, let first = prevValues.firstIndex(of: best) else { return nil }
        var position = prevStart + first
        var path = [position]
        var windowStart = prevStart
        for boundary in stride(from: 2 * anchors.count - 1, to: 0, by: -1) {
            guard let (start, index) = backpointers[boundary], index.indices.contains(position - windowStart) else { return nil }
            position = start + index[position - windowStart]
            windowStart = start
            path.append(position)
        }
        path.reverse()
        return (0..<anchors.count).map { (path[2 * $0], path[2 * $0 + 1]) }
    }
}

/// The word timestamp head's vocabulary: its own byte-fallback BPE (alignment_tokenizer/ on the Hub, exported to
/// alignment.json), and the normalization in front of it, as transformers' processor applies them to one word.
final class AlignmentTokenizer {
    private let vocab: [String: Int]
    private let merges: [UInt64: (rank: Int, id: Int)]  // (left id << 32 | right id) -> rank, merged id
    let blank: Int
    private let unk: Int?

    init(folder: URL) throws {
        struct File: Decodable { let vocab: [String: Int]; let merges: [[String]]; let unk: String?; let blank: Int }
        let url = folder.appendingPathComponent("alignment.json")
        guard FileManager.default.fileExists(atPath: url.path) else {
            throw EngineError.badModel("no alignment.json (the word timestamp head's vocabulary); run tools/export.py again")
        }
        let file = try JSONDecoder().decode(File.self, from: capMetadata(url, .alignment))
        vocab = file.vocab
        blank = file.blank
        unk = file.unk.flatMap { file.vocab[$0] }
        var m: [UInt64: (Int, Int)] = [:]
        for (rank, pair) in file.merges.enumerated() {
            guard pair.count == 2, let a = vocab[pair[0]], let b = vocab[pair[1]], let id = vocab[pair[0] + pair[1]] else {
                throw EngineError.badModel("alignment.json has a merge outside its vocabulary")
            }
            m[UInt64(a) << 32 | UInt64(b)] = (rank, id)
        }
        merges = m
    }

    /// The CTC labels of one word, as `_map_to_ctc_labels`: NFKC and case folding, then the tokenizer's normalizer
    /// (whitespace to one space; control characters, punctuation and symbols dropped, except a decimal point between
    /// digits; stripped; "▁" in front and for spaces), then BPE. The blank (the word-start marker alone) is dropped.
    func labels(_ word: String) -> [Int] {
        if word.utf8.allSatisfy({ $0 < 0x80 }) { return asciiLabels(word) }
        let folded = word.precomposedStringWithCompatibilityMapping.folding(options: .caseInsensitive, locale: nil)
        func isDigit(_ s: Unicode.Scalar) -> Bool {
            let c = s.properties.generalCategory
            return c == .decimalNumber || c == .otherNumber
        }
        // whitespace runs (and U+001C...U+001F) to one space
        var a: [Unicode.Scalar] = []
        for s in folded.unicodeScalars {
            if s.properties.isWhitespace || (0x1C...0x1F).contains(s.value) {
                if a.last != " " { a.append(" ") }
            } else {
                a.append(s)
            }
        }
        // the Arabic decimal separator between digits to "."
        for i in a.indices where a[i] == "\u{066B}" && i > 0 && i + 1 < a.count && isDigit(a[i - 1]) && isDigit(a[i + 1]) {
            a[i] = "."
        }
        // drop control characters, punctuation and symbols, except "." between digits
        var b: [Unicode.Scalar] = []
        for (i, s) in a.enumerated() {
            if s == "." {
                if i > 0 && i + 1 < a.count && isDigit(a[i - 1]) && isDigit(a[i + 1]) { b.append(s) }
                continue
            }
            switch s.properties.generalCategory {
            case .control, .format, .surrogate, .privateUse, .unassigned,
                 .connectorPunctuation, .dashPunctuation, .openPunctuation, .closePunctuation, .initialPunctuation,
                 .finalPunctuation, .otherPunctuation, .mathSymbol, .currencySymbol, .modifierSymbol, .otherSymbol:
                continue
            default:
                b.append(s)
            }
        }
        var text = String(String.UnicodeScalarView(b)).trimmingCharacters(in: .whitespaces)
            .precomposedStringWithCompatibilityMapping
        if text.isEmpty { return [] }
        text = "\u{2581}" + text.replacingOccurrences(of: " ", with: "\u{2581}")
        return bpe(text).filter { $0 != blank }
    }

    /// `labels` for ASCII, where NFKC changes nothing, folding is lowercasing, and every character that isn't a letter,
    /// a digit or a space is punctuation, a symbol or a control character (the same result, several times faster).
    private func asciiLabels(_ word: String) -> [Int] {
        let a = Array(word.utf8).map { $0 == 0x09 || $0 == 0x0A || $0 == 0x0B || $0 == 0x0C || $0 == 0x0D || (0x1C...0x1F).contains($0) ? UInt8(0x20) : $0 }
        func isDigit(_ i: Int) -> Bool { i >= 0 && i < a.count && (0x30...0x39).contains(a[i]) }
        var b: [UInt8] = []
        for (i, c) in a.enumerated() {
            switch c {
            case 0x30...0x39, 0x61...0x7A: b.append(c)
            case 0x41...0x5A: b.append(c + 0x20)
            case 0x20: if b.last != 0x20 { b.append(c) }
            case 0x2E: if isDigit(i - 1) && isDigit(i + 1) { b.append(c) }
            default: break
            }
        }
        while b.first == 0x20 { b.removeFirst() }
        while b.last == 0x20 { b.removeLast() }
        if b.isEmpty { return [] }
        return bpe("\u{2581}" + String(decoding: b, as: UTF8.self).replacingOccurrences(of: " ", with: "\u{2581}")).filter { $0 != blank }
    }

    /// Byte-fallback BPE over one string (the tokenizer has no pre-tokenizer): the lowest-ranked adjacent pair is merged
    /// first, the leftmost among equals, as tokenizers' BPE does.
    private func bpe(_ text: String) -> [Int] {
        var symbols: [Int] = []
        var pendingUnk = false
        for s in text.unicodeScalars {
            if let id = vocab[String(s)] {
                if pendingUnk, let unk { symbols.append(unk) }
                pendingUnk = false
                symbols.append(id)
                continue
            }
            let bytes = Array(String(s).utf8).map { vocab[String(format: "<0x%02X>", $0)] }
            if bytes.allSatisfy({ $0 != nil }) {
                symbols += bytes.map { $0! }  // an unknown character before these stays pending, as in tokenizers
            } else {
                pendingUnk = true  // consecutive unknowns fuse into one
            }
        }
        if pendingUnk, let unk { symbols.append(unk) }
        while symbols.count > 1 {
            var best: (rank: Int, pos: Int, id: Int)?
            for i in 0..<(symbols.count - 1) {
                if let m = merges[UInt64(symbols[i]) << 32 | UInt64(symbols[i + 1])], best == nil || m.rank < best!.rank {
                    best = (m.rank, i, m.id)
                }
            }
            guard let best else { break }
            symbols[best.pos] = best.id
            symbols.remove(at: best.pos + 1)
        }
        return symbols
    }
}
