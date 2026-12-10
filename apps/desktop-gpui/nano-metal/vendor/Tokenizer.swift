import Foundation

/// Token ids to text, as the model's tokenizer decodes them: special tokens dropped, "▁" to a space, byte-fallback
/// pieces (<0xNN>) joined into UTF-8, the leading space stripped, then trimmed (as the processor does).
final class Detokenizer {
    private let pieces: [[UInt8]]
    private let isByte: [Bool]
    private let special: Set<Int>

    private struct Vocab: Decodable {
        let pieces: [String]
        let special: [Int]
    }

    init(folder: URL) throws {
        let vocab = try JSONDecoder().decode(Vocab.self, from: capMetadata(folder.appendingPathComponent("vocab.json"), .vocab))
        special = Set(vocab.special)
        var bytes: [[UInt8]] = []
        var flags: [Bool] = []
        for piece in vocab.pieces {
            if piece.count == 6, piece.hasPrefix("<0x"), piece.hasSuffix(">"), let b = UInt8(piece.dropFirst(3).prefix(2), radix: 16) {
                bytes.append([b])
                flags.append(true)
            } else {
                bytes.append(Array(piece.replacingOccurrences(of: "\u{2581}", with: " ").utf8))
                flags.append(false)
            }
        }
        pieces = bytes
        isByte = flags
    }

    func decode(_ ids: [Int]) -> String {
        var out: [UInt8] = []
        for id in ids where id >= 0 && id < pieces.count && !special.contains(id) {
            out += pieces[id]
        }
        var text = String(decoding: out, as: UTF8.self)
        if text.hasPrefix(" ") { text.removeFirst() }
        return text.trimmingCharacters(in: .whitespacesAndNewlines)
    }
}
