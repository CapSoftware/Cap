import Foundation

/// Checks a bundle before anything reads it. The engine sizes its GPU buffers from the config and reads every tensor at
/// the offset index.json gives, and the kernels are written for one architecture. So a bundle that is damaged, or made
/// for another model, could otherwise make the engine read past weights.bin or write past a buffer. Each check here
/// throws a plain error instead.
extension Model {

    /// The architecture the Metal kernels are written for: Cohere Transcribe 2.0 Nano.
    private enum Nano {
        static let mel = (nFFT: 512, hop: 160, win: 400, bins: 128)
        static let encoder = (layers: 24, dim: 768, heads: 8, ffn: 2304, convKernel: 9)
        static let decoder = (layers: 4, dim: 1024, heads: 8, kvHeads: 4, headDim: 128, ffn: 3072, vocab: 16384)
        static let subChannels = 256

        /// Every tensor the engine reads, with its shape and type. `N` stands for the layer number.
        static let tensors: [String: (shape: [Int], dtype: String)] = {
            let D = encoder.dim, F = encoder.ffn, K = encoder.convKernel, S = subChannels
            let DD = decoder.dim, H = decoder.headDim, FD = decoder.ffn
            let qkvDec = (decoder.heads + 2 * decoder.kvHeads) * H
            return [
                "mel.filters": ([mel.bins, mel.nFFT / 2 + 1], "f32"), "mel.window": ([mel.win], "f32"),
                "sub.conv0.w": ([S, 9], "f32"), "sub.conv0.b": ([S], "f32"),
                "sub.dw1.w": ([S, 9], "f32"), "sub.dw1.b": ([S], "f32"),
                "sub.dw2.w": ([S, 9], "f32"), "sub.dw2.b": ([S], "f32"),
                "sub.pw1.w": ([S, S], "f16"), "sub.pw1.b": ([S], "f32"),
                "sub.pw2.w": ([S, S], "f16"), "sub.pw2.b": ([S], "f32"),
                "sub.out.w": ([D, S * mel.bins / 8], "f16"), "sub.out.b": ([D], "f32"),
                "enc.N.norm_feed_forward1": ([D], "f32"), "enc.N.norm_self_att": ([D], "f32"),
                "enc.N.norm_conv": ([D], "f32"), "enc.N.norm_feed_forward2": ([D], "f32"),
                "enc.N.ff1.gu.w": ([2 * F, D], "f16"), "enc.N.ff1.gu.b": ([2 * F], "f32"),
                "enc.N.ff1.down.w": ([D, F], "f16"), "enc.N.ff1.down.b": ([D], "f32"),
                "enc.N.ff2.gu.w": ([2 * F, D], "f16"), "enc.N.ff2.gu.b": ([2 * F], "f32"),
                "enc.N.ff2.down.w": ([D, F], "f16"), "enc.N.ff2.down.b": ([D], "f32"),
                "enc.N.attn.qkv.w": ([3 * D, D], "f16"), "enc.N.attn.o.w": ([D, D], "f16"), "enc.N.attn.o.b": ([D], "f32"),
                "enc.N.attn.qn": ([D / encoder.heads], "f32"), "enc.N.attn.kn": ([D / encoder.heads], "f32"),
                "enc.N.conv.pw1.w": ([2 * D, D], "f16"), "enc.N.conv.pw1.b": ([2 * D], "f32"),
                "enc.N.conv.dw.w": ([D, K], "f32"), "enc.N.conv.dw.b": ([D], "f32"),
                "enc.N.conv.pw2.w": ([D, D], "f16"), "enc.N.conv.pw2.b": ([D], "f32"),
                "enc.out_norm": ([D], "f32"),
                "dec.embed": ([decoder.vocab, DD], "f16"), "dec.norm": ([DD], "f32"),
                "dec.N.input_layernorm": ([DD], "f32"), "dec.N.post_attention_layernorm": ([DD], "f32"),
                "dec.N.final_layernorm": ([DD], "f32"),
                "dec.N.self.qkv.w": ([qkvDec, DD], "f16"), "dec.N.self.o.w": ([DD, DD], "f16"),
                "dec.N.self.qn": ([H], "f32"), "dec.N.self.kn": ([H], "f32"),
                "dec.N.cross.q.w": ([DD, DD], "f16"), "dec.N.cross.o.w": ([DD, DD], "f16"),
                "dec.N.cross.kv.w": ([2 * decoder.heads * H, D], "f16"),
                "dec.N.cross.qn": ([H], "f32"), "dec.N.cross.kn": ([H], "f32"),
                "dec.N.mlp.gu.w": ([2 * FD, DD], "f16"), "dec.N.mlp.down.w": ([DD, FD], "f16"),
            ]
        }()
    }

    static func check(config c: Config, entries: [String: Entry], fileLength: Int) throws {
        func fail(_ why: String) -> EngineError { .badModel("index.json: \(why). This engine runs Cohere Transcribe 2.0 Nano bundles made by tools/export.py.") }

        // The config must describe the architecture the kernels and buffer sizes assume.
        let m = c.mel, e = c.encoder, d = c.decoder
        guard (m.n_fft, m.hop, m.win, m.bins) == Nano.mel else { throw fail("mel settings differ from Nano's") }
        guard m.max_clip_s > 0, m.max_clip_s <= Engine.maxClipSeconds, m.overlap_s >= 0, m.overlap_s < m.max_clip_s,
              m.min_energy_window > 0, Double(m.min_energy_window) < m.max_clip_s * 16000
        else { throw fail("clip length \(m.max_clip_s) s / overlap \(m.overlap_s) s out of range (at most \(Engine.maxClipSeconds) s)") }
        guard (e.layers, e.dim, e.heads, e.ffn, e.conv_kernel) == Nano.encoder else { throw fail("encoder shape differs from Nano's") }
        let nd = Nano.decoder
        guard (d.layers, d.dim, d.heads, d.kv_heads) == (nd.layers, nd.dim, nd.heads, nd.kvHeads),
              (d.head_dim, d.ffn, d.vocab) == (nd.headDim, nd.ffn, nd.vocab)
        else { throw fail("decoder shape differs from Nano's") }
        guard c.max_length > 0, c.max_length <= d.max_positions else { throw fail("max_length \(c.max_length) out of range") }
        guard (0..<d.vocab).contains(c.eos) else { throw fail("end token \(c.eos) outside the vocabulary") }
        guard !c.prompts.isEmpty else { throw fail("no prompts") }
        for (language, modes) in c.prompts {
            for (mode, ids) in modes {
                guard !ids.isEmpty, ids.count < c.max_length, ids.allSatisfy({ (0..<d.vocab).contains($0) })
                else { throw fail("prompt \(language)/\(mode) is empty, too long or has a token outside the vocabulary") }
            }
        }

        // Every tensor must lie inside weights.bin, aligned, with a type the engine knows. Extra tensors are allowed.
        for (name, entry) in entries {
            let bytes: Int
            switch entry.dtype {
            case "f32", "f16", "i8":
                let size = entry.dtype == "f32" ? 4 : entry.dtype == "f16" ? 2 : 1
                var prod = size
                for dim in entry.shape {
                    guard dim > 0 else { throw fail("\(name) has a dimension of \(dim)") }
                    let (next, overflow) = prod.multipliedReportingOverflow(by: dim)
                    guard !overflow else { throw fail("\(name) is too large") }
                    prod = next
                }
                bytes = prod
            case "q4":
                guard entry.shape.count == 2, entry.shape[0] > 0, entry.shape[1] > 0, entry.shape[1] % 32 == 0 else {
                    throw fail("\(name) has invalid q4 shape \(entry.shape)")
                }
                let (elems, overflow) = entry.shape[0].multipliedReportingOverflow(by: entry.shape[1] / 2)
                guard !overflow else { throw fail("\(name) is too large") }
                bytes = elems
            default:
                throw fail("\(name) has unknown type \(entry.dtype)")
            }
            let (end, overflow) = entry.offset.addingReportingOverflow(bytes)
            guard entry.offset >= 0, entry.offset % 4 == 0, !overflow, end <= fileLength
            else { throw fail("\(name) lies outside weights.bin (offset \(entry.offset), \(bytes) bytes, file \(fileLength) bytes)") }
        }

        func checkQuantScale(_ name: String, entry: Entry) throws {
            let sName = name + ".s"
            guard let sEntry = entries[sName] else { throw fail("missing scale tensor \(sName)") }
            if entry.dtype == "i8" {
                guard sEntry.dtype == "f32", sEntry.shape == [entry.shape[0]] else {
                    throw fail("\(sName) is \(sEntry.dtype) \(sEntry.shape), expected f32 [\([entry.shape[0]][0])]")
                }
            } else if entry.dtype == "q4" {
                let wantShape = [entry.shape[0], entry.shape[1] / 32, 2]
                guard sEntry.dtype == "f16", sEntry.shape == wantShape else {
                    throw fail("\(sName) is \(sEntry.dtype) \(sEntry.shape), expected f16 \(wantShape)")
                }
            }
        }

        // Every tensor the engine reads must be there, with the shape and type it reads it as.
        for (pattern, want) in Nano.tensors {
            let layers = pattern.hasPrefix("enc.N.") ? e.layers : pattern.hasPrefix("dec.N.") ? d.layers : 1
            let allowEncQ8 = pattern.hasPrefix("enc.N.") && want.dtype == "f16"
            let allowDecQuant = pattern.hasPrefix("dec.N.") && want.dtype == "f16" && !pattern.hasSuffix("cross.kv.w")
            var layer0Type = ""
            for layer in 0..<layers {
                let name = layers == 1 && !pattern.contains(".N.") ? pattern : pattern.replacingOccurrences(of: ".N.", with: ".\(layer).")
                guard let entry = entries[name] else { throw fail("missing tensor \(name)") }
                let dtypeOK = entry.dtype == want.dtype
                    || (allowEncQ8 && entry.dtype == "i8")
                    || (allowDecQuant && (entry.dtype == "i8" || entry.dtype == "q4"))
                guard entry.shape == want.shape, dtypeOK
                else { throw fail("\(name) is \(entry.dtype) \(entry.shape), expected \(want.dtype) \(want.shape)") }
                if entry.dtype == "i8" || entry.dtype == "q4" {
                    try checkQuantScale(name, entry: entry)
                }
                // A decoder matrix must be stored the same way in every layer. The engine sizes each step's dispatches
                // once, from layer 0 (Engine.initIndirectArgs), and int8 and 4-bit matrices cover different numbers of
                // rows per threadgroup: a layer stored differently would have only some of its rows computed.
                if allowDecQuant {
                    if layer == 0 { layer0Type = entry.dtype }
                    guard entry.dtype == layer0Type
                    else { throw fail("\(name) is \(entry.dtype) but layer 0 stores this matrix as \(layer0Type); every decoder layer must store it the same way") }
                }
            }
        }

        // Optional untied or pre-quantized output head (`dec.head.w`): when absent, `dec.embed` is used.
        if let headEntry = entries["dec.head.w"] {
            let wantShape = [d.vocab, d.dim]
            guard headEntry.shape == wantShape, ["f16", "i8", "q4"].contains(headEntry.dtype) else {
                throw fail("dec.head.w is \(headEntry.dtype) \(headEntry.shape), expected f16/i8/q4 \(wantShape)")
            }
            if headEntry.dtype == "i8" || headEntry.dtype == "q4" {
                try checkQuantScale("dec.head.w", entry: headEntry)
            }
        }
    }
}
