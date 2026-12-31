import Accelerate
import Foundation
import Metal

/// Cohere Transcribe 2.0 Nano on the GPU: audio in, text out. Not thread-safe; one transcription at a time.
public final class Engine {
    public enum Mode: String { case verbatim, clean }

    public struct Timing {
        public var mel: Double = 0, encoder: Double = 0, decoder: Double = 0, cpuEncode: Double = 0, tokens = 0, steps = 0
        public var total: Double { mel + encoder + decoder }
        public init() {}
        mutating func add(_ t: Timing) {
            mel += t.mel; encoder += t.encoder; decoder += t.decoder; cpuEncode += t.cpuEncode
            tokens += t.tokens; steps += t.steps
        }
    }

    let gpu: GPU
    public let model: Model
    public var device: MTLDevice { gpu.device }
    private let detok: Detokenizer
    private let cfg: Model.Config

    // sizes
    static let maxClipSeconds = 35.0
    private let maxFrames: Int, maxT1: Int, maxT2: Int, maxT3: Int, maxLen: Int

    // encoder buffers
    private let audioBuf, melBuf, melStats, melTw, melBinRange, convW, sub0, sub1, sub1p, sub2, sub2p: MTLBuffer
    private let x, xn, h, qkv, ah, g, g2, enc: MTLBuffer
    private let encCosSin, decCosSin: MTLBuffer
    // decoder buffers
    private let crossKV, crossKVW, crossKNW, xd, dqkv, dah, dq, dh, logits, cacheK, cacheV, tokens, state, indirectArgs: MTLBuffer
    /// Decoder rows fed per step at most (Kernels.metal MAX_ROWS): the first step feeds the whole prompt.
    static let maxRows = 8
    // The decoder's matrices re-packed at load (see quantizeDecoder), when the bundle stores fp16 decoder weights.
    private var packed: MTLBuffer?
    /// The decoder roles that run at 4 bits; the rest run as int8. For a bundle that stores its decoder matrices already
    /// quantized this is what the bundle holds, whatever `int4` asked for at init.
    public private(set) var int4Roles: Set<Role> = []
    /// How the bundle stores the encoder blocks' matrices: "fp16", "int8", or "mixed" when it holds both.
    public var encoderWeights: String {
        let matrices = ["ff1.gu.w", "ff1.down.w", "attn.qkv.w", "attn.o.w", "conv.pw1.w", "conv.pw2.w", "ff2.gu.w", "ff2.down.w"]
        let types = Set((0..<cfg.encoder.layers).flatMap { layer in matrices.map { model.entries["enc.\(layer).\($0)"]!.dtype } })
        return types == ["i8"] ? "int8" : types == ["f16"] ? "fp16" : "mixed"
    }
    private var dec: DecoderRefs!
    private var encRefs: EncoderRefs!
    /// The word timestamp heads and their tokenizer, made the first time timestamps are asked for (Engine+Timestamps.swift).
    var alignment: (heads: AlignmentHeads, tokenizer: AlignmentTokenizer)?

    /// `int4`: decoder roles stored at 4 bits; the rest are int8. All 4-bit scores the same as fp16 (see README, Accuracy)
    /// and reads 37% fewer bytes per token than int8.
    /// `rows`: rows per simdgroup in a role's matrix-vector product (tuning).
    public init(folder: URL, int4: Set<Role> = Set(Role.allCases), rows: [Role: Int] = [:]) throws {
        gpu = try GPU()
        model = try Model(device: gpu.device, folder: folder)
        cfg = model.config
        detok = try Detokenizer(folder: folder)

        maxFrames = Int(Engine.maxClipSeconds * 16000) / cfg.mel.hop + 1
        maxT1 = (maxFrames - 1) / 2 + 1
        maxT2 = (maxT1 - 1) / 2 + 1
        maxT3 = (maxT2 - 1) / 2 + 1
        maxLen = cfg.max_length
        let D = cfg.encoder.dim, F = cfg.encoder.ffn, DD = cfg.decoder.dim, L = cfg.decoder.layers
        let device = gpu.device
        func b(_ n: Int) throws -> MTLBuffer { try capBuffer(device, n, .storageModeShared) }
        func bp(_ n: Int) throws -> MTLBuffer { try capBuffer(device, n, .storageModePrivate) }
        audioBuf = try b(Int(Engine.maxClipSeconds * 16000 + 16000) * 4)
        melBuf = try b(maxFrames * 128 * 4)
        melStats = try b(128 * 8)
        // 512-point real FFT twiddles W_512^k for k in 0..<256, plus sparse [kStart, kEnd) per mel bin
        let nFft = cfg.mel.n_fft, nb = nFft / 2 + 1
        var tw = [SIMD2<Float>](repeating: .zero, count: nFft / 2)
        for k in 0..<(nFft / 2) {
            let a = -2.0 * Double.pi * Double(k) / Double(nFft)
            tw[k] = SIMD2<Float>(Float(cos(a)), Float(sin(a)))
        }
        melTw = try capRequire(device.makeBuffer(bytes: tw, length: tw.count * 8))
        let filters = model.floats("mel.filters")
        var binRanges = [SIMD2<Int32>](repeating: .zero, count: cfg.mel.bins)
        for b in 0..<cfg.mel.bins {
            var lo = nb, hi = 0
            for k in 0..<nb where filters[b * nb + k] != 0 {
                if k < lo { lo = k }
                hi = k + 1
            }
            binRanges[b] = lo < hi ? SIMD2<Int32>(Int32(lo), Int32(hi)) : .zero
        }
        melBinRange = try capRequire(device.makeBuffer(bytes: binRanges, length: binRanges.count * 8))

        // Transpose depthwise/conv0 weights from [C][9] to [9][C] for coalesced GPU loads.
        let modelRef = model
        var convWeights: [Float] = []
        func appendTransposed(_ name: String, channels: Int) -> Int {
            let off = convWeights.count * 4
            let src = modelRef.floats(name)
            convWeights.reserveCapacity(convWeights.count + 9 * channels)
            for k in 0..<9 {
                for c in 0..<channels { convWeights.append(src[c * 9 + k]) }
            }
            return off
        }
        let subConv0WOff = appendTransposed("sub.conv0.w", channels: 256)
        let subDw1WOff = appendTransposed("sub.dw1.w", channels: 256)
        let subDw2WOff = appendTransposed("sub.dw2.w", channels: 256)
        let encDwWOffs = (0..<cfg.encoder.layers).map { appendTransposed("enc.\($0).conv.dw.w", channels: D) }
        convW = try capRequire(device.makeBuffer(bytes: convWeights, length: convWeights.count * 4))
        sub0 = try bp(max(maxT1 * 64 * 256 * 2, L * maxT3 * 2 * DD * 2))
        sub1 = try bp(maxT2 * 32 * 256 * 2)
        sub1p = try bp(maxT2 * 32 * 256 * 2)
        sub2 = try bp(maxT3 * 16 * 256 * 2)
        sub2p = try bp(maxT3 * 16 * 256 * 2)
        x = try bp(maxT3 * D * 4)
        xn = try bp(maxT3 * D * 2)
        h = try bp(maxT3 * F * 2)
        qkv = try bp((maxT3 + 32) * 3 * D * 2)  // attn_enc reads queries in blocks of 32
        ah = try bp(maxT3 * D * 2)
        g = try bp(maxT3 * D * 2)
        g2 = try bp(maxT3 * D * 2)
        enc = try bp(maxT3 * D * 2)
        crossKV = try bp(L * maxT3 * 2 * DD * 2)
        let ckvW = try b(L * 2 * DD * D * 2)
        let cknW = try b(L * cfg.decoder.head_dim * 4)
        for i in 0..<L {
            memcpy(ckvW.contents().advanced(by: i * 2 * DD * D * 2),
                   model.buffer.contents().advanced(by: model.offset("dec.\(i).cross.kv.w")), 2 * DD * D * 2)
            memcpy(cknW.contents().advanced(by: i * cfg.decoder.head_dim * 4),
                   model.buffer.contents().advanced(by: model.offset("dec.\(i).cross.kn")), cfg.decoder.head_dim * 4)
        }
        crossKVW = ckvW
        crossKNW = cknW
        let R = Engine.maxRows
        xd = try bp(R * DD * 4)
        dqkv = try bp(R * (cfg.decoder.heads + 2 * cfg.decoder.kv_heads) * cfg.decoder.head_dim * 2)
        dah = try bp(R * DD * 2)
        dq = try bp(R * DD * 2)
        dh = try bp(R * cfg.decoder.ffn * 2)
        logits = try bp(cfg.decoder.vocab * 4)
        cacheK = try bp(L * cfg.decoder.kv_heads * maxLen * cfg.decoder.head_dim * 2)
        cacheV = try bp(L * cfg.decoder.kv_heads * maxLen * cfg.decoder.head_dim * 2)
        tokens = try b(maxLen * 4)
        state = try b(32)
        indirectArgs = try b(16 * 12)

        func ropeTablePacked(_ positions: Int, _ headDim: Int, _ theta: Double) throws -> MTLBuffer {
            let half = headDim / 2
            var cs = [SIMD2<Float>](repeating: .zero, count: positions * half)
            for p in 0..<positions {
                for i in 0..<half {
                    let inv = 1.0 / pow(theta, Double(2 * i) / Double(headDim))
                    let a = Double(p) * Double(Float(inv))  // torch computes inv_freq in fp32
                    cs[p * half + i] = SIMD2<Float>(Float(cos(Double(Float(a)))), Float(sin(Double(Float(a)))))
                }
            }
            return try capRequire(device.makeBuffer(bytes: cs, length: cs.count * 8))
        }
        encCosSin = try ropeTablePacked(maxT3 + 8, D / cfg.encoder.heads, cfg.encoder.rope_theta)
        decCosSin = try ropeTablePacked(maxLen + 8, cfg.decoder.head_dim, cfg.decoder.rope_theta)
        try warmPipelines()
        guard cfg.decoder.dim == 1024 else { throw EngineError.badModel("dec_next expects a decoder width of 1024") }
        guard cfg.prompts.values.allSatisfy({ $0.values.allSatisfy { $0.count <= Engine.maxRows } }) else { throw EngineError.badModel("prompt longer than \(Engine.maxRows)") }
        encRefs = try resolveEncoder(subConv0W: subConv0WOff, subDw1W: subDw1WOff, subDw2W: subDw2WOff, encDwW: encDwWOffs)
        try quantizeDecoder(int4: int4, rows: rows)
    }

    /// The decoder's matrices, by role. Each is stored as int8 (a scale per row) or 4-bit (a scale and offset per group
    /// of 32), chosen per role: `int4` lists the roles kept at 4 bits.
    public enum Role: String, CaseIterable { case qkv, selfO = "self-o", crossQ = "cross-q", crossO = "cross-o", gateUp = "gate-up", down, head }

    /// One quantised matrix (either pre-packed in `model.buffer` or re-packed at load in `packed`), with the pipelines
    /// that multiply by it: one token, or several (the prompt).
    private struct Mat {
        let wBuf: MTLBuffer
        let q: Int, s: Int  // offsets of the packed weights and of the scales inside `wBuf`
        let pipeline: MTLComputePipelineState
        let perGroup: Int
        let threads: Int
        let tgBytes: Int
        let multiRow: MTLComputePipelineState  // one row per simdgroup, up to maxRows tokens
        let multiPerGroup: Int
        let multiThreads: Int
    }

    /// Everything a decoder step binds, so encoding a step does no lookups.
    private struct DecoderRefs {
        struct Layer {
            let qkv, selfO, crossQ, crossO, gateUp, down: Mat
            let inputNorm, crossNorm, mlpNorm: Int  // offsets in the model buffer: the RMSNorm weights before qkv, cross.q, gate-up
            let qNorm, kNorm, crossQNorm: Int
            let cache: Int, crossKV: Int  // offsets in cacheK/cacheV and crossKV
        }
        let layers: [Layer]
        let head: Mat
        let embed, finalNorm: Int
        let prep, selfAttn, selfAttnOne, crossAttn, next, embedRow: MTLComputePipelineState
        let selfAttnThreads, crossAttnThreads, selfAttnOneThreads, selfAttnOneGroups: Int
    }

    /// Prepares the decoder's matrices: pre-quantized tensors in weights.bin (`q4` or `i8`) are bound zero-copy from
    /// `model.buffer`, while any fp16 tensors are quantized once on the GPU into a private `packed` buffer.
    private func quantizeDecoder(int4: Set<Role>, rows rowChoice: [Role: Int]) throws {
        let dc = cfg.decoder
        let names: [(Role, String)] = [(.qkv, "self.qkv.w"), (.selfO, "self.o.w"), (.crossQ, "cross.q.w"), (.crossO, "cross.o.w"),
                                       (.gateUp, "mlp.gu.w"), (.down, "mlp.down.w")]
        let headName = model.entries["dec.head.w"] != nil ? "dec.head.w" : "dec.embed"
        var jobs: [(role: Role, name: String)] = [(.head, headName)]
        for i in 0..<dc.layers { jobs += names.map { ($0.0, "dec.\(i).\($0.1)") } }

        func q4Choice(_ role: Role) -> (lanes: Int, r: Int, threads: Int, tgCache: Bool) {
            switch role {
            case .qkv:    (8, 1, 128, true)
            case .selfO:  (32, 1, 64, false)
            case .crossQ: (32, 1, 256, true)
            case .crossO: (16, 1, 256, false)
            case .gateUp: (32, 1, 256, true)
            case .down:   (32, 1, 256, false)
            case .head:   (32, 2, 256, true)
            }
        }

        var runtimeJobs: [(role: Role, name: String)] = []
        var loc: [String: (buf: MTLBuffer, q: Int, s: Int, four: Bool)] = [:]
        var at: [String: (q: Int, s: Int)] = [:]
        var size = 0
        for job in jobs {
            let entry = model.entries[job.name]!
            if entry.dtype == "q4" || entry.dtype == "i8" {
                loc[job.name] = (model.buffer, entry.offset, model.offset(job.name + ".s"), entry.dtype == "q4")
                continue
            }
            runtimeJobs.append(job)
            let shape = entry.shape, rows = shape[0], K = shape[1]
            let four = int4.contains(job.role)
            let q = size, sc = q + (four ? rows * K / 2 : rows * K)
            size = (sc + (four ? rows * K / 32 * 4 : rows * 4) + 255) / 256 * 256
            at[job.name] = (q, sc)
        }
        if !runtimeJobs.isEmpty {
            let buffer = try capBuffer(gpu.device, size, .storageModePrivate)
            let cb = try capRequire(gpu.queue.makeCommandBuffer())
            let e = try capRequire(cb.makeComputeCommandEncoder(dispatchType: .concurrent))
            let q8Pipe = try gpu.pipeline("quantize_rows"), q4Pipe = try gpu.pipeline("quantize_rows_q4")
            for job in runtimeJobs {
                let shape = model.entries[job.name]!.shape, (q, sc) = at[job.name]!
                var K = Int32(shape[1])
                e.setBuffer(model.buffer, offset: model.offset(job.name), index: 0)
                e.setBuffer(buffer, offset: q, index: 1)
                e.setBuffer(buffer, offset: sc, index: 2)
                e.setBytes(&K, length: 4, index: 3)
                if int4.contains(job.role) {
                    e.setComputePipelineState(q4Pipe)
                    e.dispatchThreads(MTLSize(width: shape[1] / 32, height: shape[0], depth: 1), threadsPerThreadgroup: MTLSize(width: 32, height: 8, depth: 1))
                } else {
                    e.setComputePipelineState(q8Pipe)
                    e.dispatchThreadgroups(MTLSize(width: shape[0], height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
                }
                loc[job.name] = (buffer, q, sc, int4.contains(job.role))
            }
            e.endEncoding()
            cb.commit()
            cb.waitUntilCompleted()
            if let error = cb.error { throw error }
            packed = buffer
        } else {
            packed = nil
        }

        // Model.check makes every layer store a role's matrix the same way, so a role is 4-bit in all layers or in none.
        int4Roles = Set(jobs.filter { loc[$0.name]!.four }.map(\.role))

        func mat(_ name: String, _ role: Role) throws -> Mat {
            let (epi, norm): (Epi, Bool) = switch role {
            case .qkv, .crossQ: (.store, true)
            case .selfO, .crossO, .down: (.residual, false)
            case .gateUp: (.swiglu, true)
            case .head: (.argmax, true)
            }
            let info = loc[name]!
            let four = info.four, q = info.q, sc = info.s
            if four {
                let choice = q4Choice(role)
                let r = rowChoice[role] ?? choice.r
                let lanes = rowChoice[role] != nil ? 32 : choice.lanes
                let threads = rowChoice[role] != nil ? 256 : choice.threads
                let K = model.entries[name]!.shape[1]
                let kName = lanes == 32 ? "gemv_q4_r\(r)" : "gemv_q4_l\(lanes)_r\(r)"
                let pipeline = try gpu.pipeline(kName, ints: [0: epi.rawValue, 7: Int32(K / 32)], bools: [2: true, 4: norm, 5: choice.tgCache, 6: role == .head])
                let multiRow = try gpu.pipeline("gemv_q4_r1_rows", ints: [0: epi.rawValue, 7: Int32(K / 32)], bools: [2: true, 4: norm, 5: false, 6: false])
                let tgBytes = choice.tgCache ? (16 * (K / 32 + 1) + K / 32 + 8) * 4 : 16
                let perGroup = (threads / 32) * (32 / lanes) * r
                return Mat(wBuf: info.buf, q: q, s: sc, pipeline: pipeline, perGroup: perGroup, threads: threads, tgBytes: tgBytes,
                           multiRow: multiRow, multiPerGroup: 8, multiThreads: 256)
            } else {
                let r = rowChoice[role] ?? (role == .gateUp ? 2 : 4)
                let pipeline = try gpu.pipeline("gemv_q8_r\(r)", ints: [0: epi.rawValue], bools: [2: true, 4: norm, 6: role == .head])
                let multiRow = try gpu.pipeline("gemv_q8_r1_rows", ints: [0: epi.rawValue], bools: [2: true, 4: norm, 6: false])
                return Mat(wBuf: info.buf, q: q, s: sc, pipeline: pipeline, perGroup: 8 * r, threads: 256, tgBytes: 16,
                           multiRow: multiRow, multiPerGroup: 8, multiThreads: 256)
            }
        }
        let cacheStride = dc.kv_heads * maxLen * dc.head_dim * 2
        dec = DecoderRefs(
            layers: try (0..<dc.layers).map { i in
                let o = "dec.\(i)."
                return .init(qkv: try mat(o + "self.qkv.w", .qkv), selfO: try mat(o + "self.o.w", .selfO),
                             crossQ: try mat(o + "cross.q.w", .crossQ), crossO: try mat(o + "cross.o.w", .crossO),
                             gateUp: try mat(o + "mlp.gu.w", .gateUp), down: try mat(o + "mlp.down.w", .down),
                             inputNorm: model.offset(o + "input_layernorm"), crossNorm: model.offset(o + "post_attention_layernorm"),
                             mlpNorm: model.offset(o + "final_layernorm"),
                             qNorm: model.offset(o + "self.qn"), kNorm: model.offset(o + "self.kn"), crossQNorm: model.offset(o + "cross.qn"),
                             cache: i * cacheStride, crossKV: i * maxT3 * 2 * dc.dim * 2)
            },
            head: try mat(headName, .head), embed: model.offset("dec.embed"), finalNorm: model.offset("dec.norm"),
            prep: try gpu.pipeline("dec_prep"), selfAttn: try gpu.pipeline("dec_self_attn"),
            selfAttnOne: try gpu.pipeline("dec_self_attn_one"), crossAttn: try gpu.pipeline("dec_cross_attn"),
            next: try gpu.pipeline("dec_next"), embedRow: try gpu.pipeline("dec_embed"),
            selfAttnThreads: 128, crossAttnThreads: 256,
            selfAttnOneThreads: 256, selfAttnOneGroups: dc.heads)
    }

    /// Pre-resolved pipelines and offsets for one encoder GEMM across the M-tile buckets.
    private enum GemmOp {
        case single(MTLComputePipelineState, tm: Int, tn: Int, sgs: Int)
        case splitK(split: MTLComputePipelineState, reduce: MTLComputePipelineState, tm: Int, tn: Int, sgs: Int, sk: Int)
    }

    private struct GemmMat {
        let wBuf: MTLBuffer, w: Int, b: Int, s: Int  // s >= 0 when weights are int8 (per-row fp32 scales at offset s)
        let opXS, opS, opM, opL, opXL: GemmOp

        func pick(_ M: Int) -> GemmOp {
            if M <= 50 { return opXS }
            if M <= 110 { return opS }
            if M <= 190 { return opM }
            if M <= 2000 { return opL }
            return opXL
        }
    }

    /// Everything the encoder binds, resolved once at init so per-clip encoding does zero lookups or string allocations.
    private struct EncoderRefs {
        struct Layer {
            let normFF1, normSelfAtt, normConv, normFF2: Int
            let ff1Gu, ff1Down, attnQkv, attnO, convPw1, convPw2, ff2Gu, ff2Down: GemmMat
            let attnQn, attnKn, convDwW, convDwB: Int
        }
        let melFrames, melStats, subConv0, subDw, rmsnorm, qkNormRope96, attnEnc, dwconvSilu, crossKVNormTranspose: MTLComputePipelineState
        let melFilters, melWindow: Int
        let subConv0W, subConv0B, subDw1W, subDw1B, subDw2W, subDw2B: Int
        let subPw1, subPw2, subOut: GemmMat
        let encOutNorm: Int
        let layers: [Layer]
        let crossKV: GemmMat
    }

    private func resolveEncoder(subConv0W: Int, subDw1W: Int, subDw2W: Int, encDwW: [Int]) throws -> EncoderRefs {
        let c = cfg.encoder, D = c.dim, F = c.ffn, dc = cfg.decoder, DD = dc.dim
        func gmat(_ wt: String?, wBuf: MTLBuffer? = nil, _ bias: String?, N: Int, K: Int, epi: Epi) throws -> GemmMat {
            let paired = epi == .swiglu || epi == .glu
            let hasBias = bias != nil
            let isQ8 = wt.flatMap { model.entries[$0]?.dtype == "i8" } ?? false
            let scaleOff = (isQ8 && wt != nil) ? model.offset(wt! + ".s") : -1
            let prefix = isQ8 ? "gemm_q8" : "gemm"
            func makeOp(_ M: Int) throws -> GemmOp {
                if let sk = Engine.gemmSplitK(M: M, N: N, K: K, epi: epi) {
                    let pSplit = try gpu.pipeline("\(prefix)_splitk\(sk.sk)_\(sk.tm)x\(sk.tn)_\(sk.sgs)", ints: [0: epi.rawValue], bools: [1: hasBias])
                    let pRed = try gpu.pipeline("gemm_splitk\(sk.sk)_reduce", ints: [0: epi.rawValue], bools: [1: hasBias, 8: isQ8])
                    return .splitK(split: pSplit, reduce: pRed, tm: sk.tm, tn: sk.tn, sgs: sk.sgs, sk: sk.sk)
                }
                let t = Engine.gemmTile(M: M, N: N, K: K, paired: paired)
                let p = try gpu.pipeline("\(prefix)_\(t.0)x\(t.1)_\(t.2)", ints: [0: epi.rawValue], bools: [1: hasBias])
                return .single(p, tm: t.0, tn: t.1, sgs: t.2)
            }
            return GemmMat(wBuf: wBuf ?? model.buffer, w: wt.map { model.offset($0) } ?? 0,
                           b: bias.map { model.offset($0) } ?? 0, s: scaleOff,
                           opXS: try makeOp(38), opS: try makeOp(75), opM: try makeOp(138), opL: try makeOp(400), opXL: try makeOp(4600))
        }
        let layers = try (0..<c.layers).map { i in
            let o = "enc.\(i)."
            return EncoderRefs.Layer(
                normFF1: model.offset(o + "norm_feed_forward1"),
                normSelfAtt: model.offset(o + "norm_self_att"),
                normConv: model.offset(o + "norm_conv"),
                normFF2: model.offset(o + "norm_feed_forward2"),
                ff1Gu: try gmat(o + "ff1.gu.w", o + "ff1.gu.b", N: F, K: D, epi: .swiglu),
                ff1Down: try gmat(o + "ff1.down.w", o + "ff1.down.b", N: D, K: F, epi: .residual),
                attnQkv: try gmat(o + "attn.qkv.w", nil, N: 3 * D, K: D, epi: .store),
                attnO: try gmat(o + "attn.o.w", o + "attn.o.b", N: D, K: D, epi: .residual),
                convPw1: try gmat(o + "conv.pw1.w", o + "conv.pw1.b", N: D, K: D, epi: .glu),
                convPw2: try gmat(o + "conv.pw2.w", o + "conv.pw2.b", N: D, K: D, epi: .residual),
                ff2Gu: try gmat(o + "ff2.gu.w", o + "ff2.gu.b", N: F, K: D, epi: .swiglu),
                ff2Down: try gmat(o + "ff2.down.w", o + "ff2.down.b", N: D, K: F, epi: .residual),
                attnQn: model.offset(o + "attn.qn"),
                attnKn: model.offset(o + "attn.kn"),
                convDwW: encDwW[i],
                convDwB: model.offset(o + "conv.dw.b"))
        }
        return EncoderRefs(
            melFrames: try gpu.pipeline("mel_frames"),
            melStats: try gpu.pipeline("mel_stats"),
            subConv0: try gpu.pipeline("sub_conv0"),
            subDw: try gpu.pipeline("sub_dw"),
            rmsnorm: try gpu.pipeline("rmsnorm_rows"),
            qkNormRope96: try gpu.pipeline("qk_norm_rope96"),
            attnEnc: try gpu.pipeline("attn_enc"),
            dwconvSilu: try gpu.pipeline("dwconv_silu"),
            crossKVNormTranspose: try gpu.pipeline("cross_kv_norm_transpose"),
            melFilters: model.offset("mel.filters"),
            melWindow: model.offset("mel.window"),
            subConv0W: subConv0W,
            subConv0B: model.offset("sub.conv0.b"),
            subDw1W: subDw1W,
            subDw1B: model.offset("sub.dw1.b"),
            subDw2W: subDw2W,
            subDw2B: model.offset("sub.dw2.b"),
            subPw1: try gmat("sub.pw1.w", "sub.pw1.b", N: 256, K: 256, epi: .silu),
            subPw2: try gmat("sub.pw2.w", "sub.pw2.b", N: 256, K: 256, epi: .silu),
            subOut: try gmat("sub.out.w", "sub.out.b", N: D, K: 4096, epi: .float),
            encOutNorm: model.offset("enc.out_norm"),
            layers: layers,
            crossKV: try gmat(nil, wBuf: crossKVW, nil, N: dc.layers * 2 * DD, K: D, epi: .store))
    }

    // MARK: - public API

    /// Chunk texts join with a space, except in languages written without spaces between words.
    static func separator(_ language: String) -> String { language == "zh" || language == "ja" ? "" : " " }

    static let silencePeakThreshold: Float = 1e-3  // -60 dBFS
    private static let minRecoverySplitSamples = 4 * 16000
    private static let maxRecoveryDepth = 2

    static func peakAmplitude(_ samples: ArraySlice<Float>) -> Float {
        guard !samples.isEmpty else { return 0 }
        var peak: Float = 0
        samples.withUnsafeBufferPointer { buf in
            guard let base = buf.baseAddress else { return }
            vDSP_maxmgv(base, 1, &peak, vDSP_Length(buf.count))
        }
        return peak
    }

    /// Detects autoregressive repetition loops (e.g. a 1–4 word phrase repeating ≥ 5 times in a row,
    /// or a 1–8 word n-gram repeating enough to dominate the decoded window).
    public static func hasLoop(_ text: String) -> Bool {
        let words = text.lowercased().split(whereSeparator: { !$0.isLetter && !$0.isNumber && $0 != "'" }).map(String.init)
        guard words.count >= 10 else { return false }
        for span in 1...4 where words.count >= span * 5 {
            var run = 1
            var i = span
            while i + span <= words.count {
                if words[i..<(i + span)] == words[(i - span)..<i] {
                    run += 1
                    if run >= 5 { return true }
                    i += span
                } else {
                    run = 1
                    i += 1
                }
            }
        }
        for span in 2...min(8, words.count / 3) {
            var counts: [String: Int] = [:]
            var maxCount = 0
            for i in 0...(words.count - span) {
                let key = words[i..<(i + span)].joined(separator: " ")
                let c = (counts[key] ?? 0) + 1
                counts[key] = c
                if c > maxCount { maxCount = c }
            }
            if maxCount >= 4 && maxCount * span * 2 >= words.count { return true }
        }
        return false
    }

    /// Finds the lowest-energy cut point near the midpoint of `chunk` for loop/cap recovery.
    static func quietMidpoint(_ chunk: ArraySlice<Float>, win: Int) -> Int {
        let base = chunk.startIndex, count = chunk.count
        let mid = base + count / 2
        let halfSearch = min(count / 4, 2 * 16000)
        let start = max(base + count / 4, mid - halfSearch)
        let end = min(base + count - count / 4, mid + halfSearch)
        guard end - start > win else { return mid }
        var best = Float.infinity, split = mid
        var i = start
        while i + win <= end {
            var e: Float = 0
            for j in 0..<win { let v = chunk[i + j]; e += v * v }
            if e < best { best = e; split = i + win / 2 }
            i += win
        }
        return split
    }

    func needsRecovery(_ chunk: ArraySlice<Float>, text: String, hitCap: Bool, depth: Int) -> Bool {
        (hitCap || (!text.isEmpty && Self.hasLoop(text))) && depth < Self.maxRecoveryDepth
            && chunk.count >= 2 * Self.minRecoverySplitSamples
    }

    /// Splits long audio at its quietest point near each 35 s boundary, as Cohere's feature extractor does.
    static func split(_ audio: UnsafeBufferPointer<Float>, config c: Model.Config.Mel) -> [Range<Int>] {
        let chunk = Int((c.max_clip_s * 16000).rounded()), context = Int((c.overlap_s * 16000).rounded())
        let win = c.min_energy_window
        var out: [Range<Int>] = []
        var idx = 0
        while idx < audio.count {
            if idx + chunk >= audio.count { out.append(idx..<audio.count); break }
            let start = max(idx, idx + chunk - context), end = min(idx + chunk, audio.count)
            var split = idx + chunk
            if end > start {
                if end - start <= win {
                    split = (start + end) / 2
                } else {
                    var best = Float.infinity
                    split = start
                    var i = 0
                    while i < end - start - win {
                        var e: Float = 0
                        for j in 0..<win { let v = audio[start + i + j]; e += v * v }
                        e = (e / Float(win)).squareRoot()
                        if e < best { best = e; split = start + i }
                        i += win
                    }
                }
            }
            split = max(idx + 1, min(split, audio.count))
            out.append(idx..<split)
            idx = split
        }
        return out
    }

    // MARK: - one chunk

    /// Frames after the feature extractor and after each of the three stride-2 subsampling convolutions.
    private func frames(_ samples: Int) -> (T: Int, T1: Int, T2: Int, T3: Int) {
        let T = samples / cfg.mel.hop  // the frames the extractor keeps
        let T1 = (T - 1) / 2 + 1, T2 = (T1 - 1) / 2 + 1, T3 = (T2 - 1) / 2 + 1
        return (T, T1, T2, T3)
    }

    /// One chunk's text, its timing, and whether the decoder ran to its length cap without an end token.
    /// `heads`: also run the word timestamp heads on this chunk's encoder pass (their outputs are read after it returns).
    /// They read encoder blocks 8 and 18, which only the GPU encoder has, so a chunk with heads always encodes on the GPU.
    func transcribeChunk(_ audio: ArraySlice<Float>, mode: Mode, language: String, heads: AlignmentHeads? = nil) throws
        -> (String, Timing, Bool) {
        var timing = Timing()
        let (T, T1, T2, T3) = frames(audio.count)
        guard T >= 2 else { return ("", timing, false) }
        let t0 = Date()
        audio.withUnsafeBufferPointer { samples in
            guard let base = samples.baseAddress else { return }
            var low: Float = -1, high: Float = 1
            let output = audioBuf.contents().assumingMemoryBound(to: Float.self)
            vDSP_vclip(base, 1, &low, &high, output, 1, vDSP_Length(samples.count))
        }
        timing.mel = Date().timeIntervalSince(t0)  // the copy; the features themselves are made on the GPU
        let t1 = Date()
        let d = try decode(T3: T3, cross: enc, mode: mode, language: language) { pass in
            encodeMel(pass, samples: audio.count, T: T, audio: audioBuf, mel: melBuf, stats: melStats)
            encodeEncoder(pass, T: T, T1: T1, T2: T2, T3: T3, heads: heads)
            heads?.encode(pass, T: T, T3: T3, mel: melBuf, melStats: melStats)
        }
        timing.encoder = d.cb.gpuEndTime - d.cb.gpuStartTime  // GPU time of the encoder
        timing.decoder = Date().timeIntervalSince(t1) - timing.encoder
        timing.cpuEncode = d.cpuEncode
        timing.tokens = d.ids.count
        timing.steps = d.steps
        return (detok.decode(d.ids), timing, d.hitCap)
    }

    /// The decoder over one chunk's encoder output in `cross` (T3 rows): `prefix` encodes anything that must run first
    /// in the same command buffer (the GPU encoder), then come the cross-attention keys and values, then the steps.
    /// Returns the token ids, the first command buffer, the steps encoded, the CPU time spent encoding the first, and
    /// whether the steps ran out before an end token.
    private func decode(T3: Int, cross: MTLBuffer, mode: Mode, language: String, prefix: (Pass) throws -> Void) throws
        -> (ids: [Int], cb: MTLCommandBuffer, steps: Int, cpuEncode: Double, hitCap: Bool) {
        // decoder state
        guard let prompt = cfg.prompts[language]?[mode.rawValue] else {
            let supported = cfg.prompts.keys.sorted().joined(separator: ", ")
            throw EngineError.badModel("unsupported language '\(language)' (exported: \(supported)). Re-run tools/export.py.")
        }
        let tok = tokens.contents().assumingMemoryBound(to: Int32.self)
        for (i, id) in prompt.enumerated() { tok[i] = Int32(id) }
        let st = state.contents().assumingMemoryBound(to: Int32.self)
        st[0] = Int32(prompt.count - 1); st[1] = 0; st[2] = Int32(prompt.count); st[3] = Int32(maxLen); st[4] = Int32(cfg.eos)

        let t1 = Date()
        let cb = try capRequire(gpu.queue.makeCommandBuffer())
        let pass = try Pass(cb)
        try prefix(pass)
        encodeCrossKV(pass, from: cross, T3: T3)
        encodeEmbedding(pass, rows: prompt.count)
        pass.end()
        cb.commit()
        let cpuEncode = Date().timeIntervalSince(t1)

        // Decoder steps (the first feeds the whole prompt, each later one a token), pipelined in 8-step chunks so the
        // GPU stays fed with zero bubbles while reducing CB overhead and checking unified-memory `st[1]` between chunks.
        let maxSteps = maxLen - prompt.count
        initIndirectArgs(idle: false)
        var encodedSteps = 0
        var inflight: [MTLCommandBuffer] = [cb]
        defer { for pending in inflight { pending.waitUntilCompleted() } }
        while encodedSteps < maxSteps && st[1] == 0 {
            while inflight.count >= 2 {
                let oldest = inflight.removeFirst()
                oldest.waitUntilCompleted()
                if let error = oldest.error { throw error }
            }
            if st[1] != 0 { break }
            let n = min(8, maxSteps - encodedSteps)
            let cbStep = try capRequire(gpu.queue.makeCommandBuffer())
            let stepPass = try Pass(cbStep)
            encodeSteps(stepPass, count: n, S: T3, firstRows: encodedSteps == 0 ? prompt.count : 1)
            stepPass.end()
            cbStep.commit()
            inflight.append(cbStep)
            encodedSteps += n
        }
        for c in inflight { c.waitUntilCompleted() }
        if let error = cb.error ?? inflight.compactMap(\.error).first { throw error }
        inflight.removeAll()
        let count = Int(st[0]) + 2
        guard count >= prompt.count else { throw EngineError.badModel("invalid decoder position") }
        let ids = (prompt.count..<min(count, maxLen)).map { Int(tok[$0]) }
        // dec_next sets done for both EOS and a full buffer, including EOS in the last slot.
        let hitCap = ids.count == maxSteps && ids.last != cfg.eos
        return (ids, cb, encodedSteps, cpuEncode, hitCap)
    }

    // MARK: - encoding helpers

    private enum Epi: Int32 { case store = 0, swiglu = 1, glu = 2, silu = 3, residual = 4, float = 5, argmax = 6 }

    private func w(_ name: String) -> (MTLBuffer, Int) { (model.buffer, model.offset(name)) }

    /// Tile for the sequence matrix multiply (rows, columns, simdgroups), tuned on Apple M3 Pro (gemmbench).
    static func gemmTile(M: Int, N: Int, K: Int, paired: Bool) -> (Int, Int, Int) {
        switch (N, K, paired) {
        case (256, 256, false): M <= 2000 ? (16, 32, 4) : (64, 64, 8)
        case (768, 4096, false): (16, 32, 2)
        case (2304, 768, true): M <= 110 ? (16, 64, 4) : (16, 128, 4)
        case (768, 2304, false): (16, 32, 2)
        case (2304, 768, false): M <= 50 ? (8, 128, 4) : M <= 110 ? (16, 64, 4) : M <= 190 ? (16, 32, 2) : (16, 128, 4)
        case (768, 768, true): M <= 110 ? (16, 32, 2) : (16, 64, 4)
        case (768, 768, false): M <= 50 ? (8, 32, 2) : M <= 110 ? (16, 32, 2) : M <= 190 ? (16, 64, 4) : (32, 32, 4)
        case (2048, 768, false): M <= 80 ? (16, 32, 2) : M <= 160 ? (16, 64, 4) : (32, 32, 4)
        case (8192, 768, false): M <= 50 ? (8, 64, 2) : M <= 110 ? (16, 32, 1) : (16, 128, 4)
        default: (16, 32, 2)
        }
    }

    /// Split-K configuration when splitting K beats single-pass GEMM (uses dead `sub0` scratch; never for crossKV).
    private static func gemmSplitK(M: Int, N: Int, K: Int, epi: Epi) -> (tm: Int, tn: Int, sgs: Int, sk: Int)? {
        switch (N, K, epi) {
        case (768, 4096, .float):
            if M <= 50 { return (16, 32, 2, 4) }
            if M <= 110 { return (16, 64, 4, 2) }
            if M <= 190 { return (16, 32, 1, 4) }
            return nil
        case (768, 2304, .residual):
            if M <= 160 { return (16, 32, 2, 4) }
            return nil
        case (768, 768, .glu):
            if M <= 50 { return (8, 64, 2, 4) }
            if M <= 110 { return (16, 64, 4, 2) }
            return nil
        default:
            return nil
        }
    }

    /// Every (shape, epilogue, bias) the encoder multiplies with, for compiling pipelines up front.
    private var gemmShapes: [(N: Int, K: Int, epi: Epi, bias: Bool)] {
        let D = cfg.encoder.dim, F = cfg.encoder.ffn
        return [(256, 256, .silu, true), (D, 4096, .float, true), (F, D, .swiglu, true), (D, F, .residual, true), (3 * D, D, .store, false),
                (D, D, .residual, true), (D, D, .glu, true), (cfg.decoder.layers * 2 * cfg.decoder.dim, D, .store, false)]
    }

    private func gemm(_ pass: Pass, _ label: String, x: (MTLBuffer, Int), mat: GemmMat, out: (MTLBuffer, Int),
                      M: Int, N: Int, K: Int, scale: Float = 1) {
        var params = (Int32(M), Int32(N), Int32(K), scale)
        switch mat.pick(M) {
        case let .splitK(pSplit, pRed, tm, tn, sgs, sk):
            var e = pass.begin(label)
            e.setComputePipelineState(pSplit)
            e.setBuffer(x.0, offset: x.1, index: 0)
            e.setBuffer(mat.wBuf, offset: mat.w, index: 1)
            e.setBuffer(sub0, offset: 0, index: 2)
            e.setBytes(&params, length: 16, index: 3)
            e.dispatchThreadgroups(MTLSize(width: (N + tn - 1) / tn, height: (M + tm - 1) / tm, depth: sk),
                                   threadsPerThreadgroup: MTLSize(width: 32 * sgs, height: 1, depth: 1))
            e = pass.begin(label)
            e.setComputePipelineState(pRed)
            e.setBuffer(sub0, offset: 0, index: 0)
            e.setBuffer(model.buffer, offset: mat.b, index: 1)
            e.setBuffer(out.0, offset: out.1, index: 2)
            e.setBytes(&params, length: 16, index: 3)
            e.setBuffer(model.buffer, offset: mat.s >= 0 ? mat.s : 0, index: 4)
            e.dispatchThreads(MTLSize(width: N / 4, height: M, depth: 1),
                              threadsPerThreadgroup: MTLSize(width: 16, height: 16, depth: 1))
        case let .single(p, tm, tn, sgs):
            let e = pass.begin(label)
            e.setComputePipelineState(p)
            e.setBuffer(x.0, offset: x.1, index: 0)
            e.setBuffer(mat.wBuf, offset: mat.w, index: 1)
            e.setBuffer(model.buffer, offset: mat.b, index: 2)
            e.setBuffer(out.0, offset: out.1, index: 3)
            e.setBytes(&params, length: 16, index: 4)
            if mat.s >= 0 { e.setBuffer(model.buffer, offset: mat.s, index: 5) }
            e.dispatchThreadgroups(MTLSize(width: (N + tn - 1) / tn, height: (M + tm - 1) / tm, depth: 1),
                                   threadsPerThreadgroup: MTLSize(width: 32 * sgs, height: 1, depth: 1))
        }
    }

    private struct BoundState {
        var bufs = [ObjectIdentifier?](repeating: nil, count: 10)
        var offs = [Int](repeating: -1, count: 10)
        mutating func bind(_ e: MTLComputeCommandEncoder, _ buf: MTLBuffer, offset: Int, index: Int) {
            let id = ObjectIdentifier(buf)
            if bufs[index] == id {
                if offs[index] != offset {
                    e.setBufferOffset(offset, index: index)
                    offs[index] = offset
                }
            } else {
                e.setBuffer(buf, offset: offset, index: index)
                bufs[index] = id
                offs[index] = offset
            }
        }
        mutating func bytes(_ e: MTLComputeCommandEncoder, _ ptr: UnsafeRawPointer, length: Int, index: Int) {
            e.setBytes(ptr, length: length, index: index)
            bufs[index] = nil
            offs[index] = -1
        }
    }

    /// y = W x for `rows` consecutive rows of x (row stride K) into rows of y (stride N). norm: offset of the RMSNorm
    /// weight in front of this matrix (for the pipelines built with NORM). xOffset: byte offset of the first row.
    private func gemv(_ pass: Pass, _ label: String, _ w: Mat, x: MTLBuffer, xOffset: Int = 0, out: MTLBuffer, N: Int, K: Int,
                      rows: Int, norm: Int = 0, indirectSlot: Int = -1, bound: inout BoundState) {
        let e = pass.begin(label)
        let multi = rows > 1
        e.setComputePipelineState(multi ? w.multiRow : w.pipeline)
        bound.bind(e, w.wBuf, offset: w.q, index: 0)
        bound.bind(e, x, offset: xOffset, index: 1)
        bound.bind(e, w.wBuf, offset: w.s, index: 2)
        bound.bind(e, out, offset: 0, index: 3)
        var params = (Int32(N), Int32(K), Int32(rows), Float(1), Float(cfg.decoder.eps))
        bound.bytes(e, &params, length: 20, index: 4)
        bound.bind(e, state, offset: 0, index: 5)
        bound.bind(e, model.buffer, offset: norm, index: 6)
        e.setThreadgroupMemoryLength(multi ? 16 : w.tgBytes, index: 0)
        let th = multi ? w.multiThreads : w.threads
        if indirectSlot >= 0 && !multi {
            e.dispatchThreadgroups(indirectBuffer: indirectArgs, indirectBufferOffset: indirectSlot * 12,
                                   threadsPerThreadgroup: MTLSize(width: th, height: 1, depth: 1))
        } else {
            let pg = multi ? w.multiPerGroup : w.perGroup
            e.dispatchThreadgroups(MTLSize(width: (N + pg - 1) / pg, height: 1, depth: 1),
                                   threadsPerThreadgroup: MTLSize(width: th, height: 1, depth: 1))
        }
    }

    private func rmsnorm(_ pass: Pass, x xin: MTLBuffer, wOff: Int, y: MTLBuffer, rows: Int, D: Int, eps: Double) {
        let e = pass.begin("enc rmsnorm")
        e.setComputePipelineState(encRefs.rmsnorm)
        e.setBuffer(xin, offset: 0, index: 0)
        e.setBuffer(model.buffer, offset: wOff, index: 1)
        e.setBuffer(y, offset: 0, index: 2)
        var params = (Int32(D), Float(eps))
        e.setBytes(&params, length: 8, index: 3)
        e.dispatchThreadgroups(MTLSize(width: rows, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 64, height: 1, depth: 1))
    }

    private func normRope96(_ pass: Pass, buf: (MTLBuffer, Int), rows: Int, rowStride: Int, qHeads: Int,
                            kHeads: Int, qOff: Int, kOff: Int, qwOff: Int, kwOff: Int, rope: Bool, eps: Double) {
        let nsg = 4
        let e = pass.begin("qk_norm_rope96")
        e.setComputePipelineState(encRefs.qkNormRope96)
        e.setBuffer(buf.0, offset: buf.1, index: 0)
        e.setBuffer(model.buffer, offset: qwOff, index: 1)
        e.setBuffer(model.buffer, offset: kwOff, index: 2)
        e.setBuffer(encCosSin, offset: 0, index: 3)
        var params = (Int32(rowStride), Int32(qHeads), Int32(kHeads), Int32(qOff), Int32(kOff), Int32(0), Int32(rope ? 1 : 0), Float(eps))
        e.setBytes(&params, length: 32, index: 4)
        e.dispatchThreadgroups(MTLSize(width: rows, height: (qHeads + kHeads + nsg - 1) / nsg, depth: 1),
                               threadsPerThreadgroup: MTLSize(width: 32 * nsg, height: 1, depth: 1))
    }

    /// Log-mel frames of `audio` into `mel`, and their per-bin (mean, inverse std) into `stats`.
    private func encodeMel(_ pass: Pass, samples: Int, T: Int, audio audioBuf: MTLBuffer, mel melBuf: MTLBuffer, stats melStats: MTLBuffer) {
        var e = pass.begin("mel")
        e.setComputePipelineState(encRefs.melFrames)
        e.setBuffer(audioBuf, offset: 0, index: 0)
        e.setBuffer(model.buffer, offset: encRefs.melWindow, index: 1)
        e.setBuffer(melTw, offset: 0, index: 2)
        e.setBuffer(model.buffer, offset: encRefs.melFilters, index: 3)
        e.setBuffer(melBinRange, offset: 0, index: 4)
        e.setBuffer(melBuf, offset: 0, index: 5)
        var nt = SIMD2<Int32>(Int32(samples), Int32(T)), pg = SIMD2<Float>(Float(cfg.mel.preemphasis), Float(cfg.mel.log_guard))
        e.setBytes(&nt, length: 8, index: 6)
        e.setBytes(&pg, length: 8, index: 7)
        e.dispatchThreadgroups(MTLSize(width: (T + 3) / 4, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 128, height: 1, depth: 1))
        e = pass.begin("mel")
        e.setComputePipelineState(encRefs.melStats)
        e.setBuffer(melBuf, offset: 0, index: 0)
        e.setBuffer(melStats, offset: 0, index: 1)
        var tFrames = Int32(T), normEps = Float(cfg.mel.norm_eps)
        e.setBytes(&tFrames, length: 4, index: 2)
        e.setBytes(&normEps, length: 4, index: 3)
        e.dispatchThreadgroups(MTLSize(width: 4, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
    }

    /// The encoder on the GPU: melBuf and melStats in, `enc` out.
    private func encodeEncoder(_ pass: Pass, T: Int, T1: Int, T2: Int, T3: Int, heads: AlignmentHeads? = nil) {
        let c = cfg.encoder, D = c.dim, F = c.ffn
        // subsampler
        var e = pass.begin("sub_conv0")
        e.setComputePipelineState(encRefs.subConv0)
        e.setBuffer(melBuf, offset: 0, index: 0)
        e.setBuffer(convW, offset: encRefs.subConv0W, index: 1)
        e.setBuffer(model.buffer, offset: encRefs.subConv0B, index: 2)
        e.setBuffer(sub0, offset: 0, index: 3)
        var d2 = SIMD2<Int32>(Int32(T), Int32(T1))
        e.setBytes(&d2, length: 8, index: 4)
        e.setBuffer(melStats, offset: 0, index: 5)
        e.dispatchThreadgroups(MTLSize(width: 1, height: 16, depth: T1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))

        func dw(_ input: MTLBuffer, _ output: MTLBuffer, Ti: Int, To: Int, Fi: Int, wOff: Int, bOff: Int) {
            e = pass.begin("sub_dw")
            e.setComputePipelineState(encRefs.subDw)
            e.setBuffer(input, offset: 0, index: 0)
            e.setBuffer(convW, offset: wOff, index: 1)
            e.setBuffer(model.buffer, offset: bOff, index: 2)
            e.setBuffer(output, offset: 0, index: 3)
            var d3 = SIMD3<Int32>(Int32(Ti), Int32(To), Int32(Fi))
            e.setBytes(&d3, length: 16, index: 4)
            e.dispatchThreadgroups(MTLSize(width: 1, height: (Fi / 2) / 4, depth: To), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
        }
        dw(sub0, sub1, Ti: T1, To: T2, Fi: 64, wOff: encRefs.subDw1W, bOff: encRefs.subDw1B)
        gemm(pass, "gemm silu 256x256", x: (sub1, 0), mat: encRefs.subPw1, out: (sub1p, 0), M: T2 * 32, N: 256, K: 256)
        dw(sub1p, sub2, Ti: T2, To: T3, Fi: 32, wOff: encRefs.subDw2W, bOff: encRefs.subDw2B)
        gemm(pass, "gemm silu 256x256", x: (sub2, 0), mat: encRefs.subPw2, out: (sub2p, 0), M: T3 * 16, N: 256, K: 256)
        gemm(pass, "gemm float 768x4096", x: (sub2p, 0), mat: encRefs.subOut, out: (x, 0), M: T3, N: D, K: 4096)

        var tBytes = Int32(T3)
        for (i, l) in encRefs.layers.enumerated() {
            // feed-forward 1 (half step)
            rmsnorm(pass, x: x, wOff: l.normFF1, y: xn, rows: T3, D: D, eps: c.eps)
            gemm(pass, "gemm swiglu 2304x768", x: (xn, 0), mat: l.ff1Gu, out: (h, 0), M: T3, N: F, K: D)
            gemm(pass, "gemm residual 768x2304", x: (h, 0), mat: l.ff1Down, out: (x, 0), M: T3, N: D, K: F, scale: 0.5)
            // self-attention
            rmsnorm(pass, x: x, wOff: l.normSelfAtt, y: xn, rows: T3, D: D, eps: c.eps)
            gemm(pass, "gemm store 2304x768", x: (xn, 0), mat: l.attnQkv, out: (qkv, 0), M: T3, N: 3 * D, K: D)
            normRope96(pass, buf: (qkv, 0), rows: T3, rowStride: 3 * D, qHeads: c.heads, kHeads: c.heads, qOff: 0, kOff: D,
                       qwOff: l.attnQn, kwOff: l.attnKn, rope: true, eps: c.eps)
            e = pass.begin("attn_enc")
            e.setComputePipelineState(encRefs.attnEnc)
            e.setBuffer(qkv, offset: 0, index: 0)
            e.setBuffer(ah, offset: 0, index: 1)
            e.setBytes(&tBytes, length: 4, index: 2)
            e.dispatchThreadgroups(MTLSize(width: (T3 + 31) / 32, height: c.heads, depth: 1), threadsPerThreadgroup: MTLSize(width: 128, height: 1, depth: 1))
            gemm(pass, "gemm residual 768x768", x: (ah, 0), mat: l.attnO, out: (x, 0), M: T3, N: D, K: D)
            // convolution module
            rmsnorm(pass, x: x, wOff: l.normConv, y: xn, rows: T3, D: D, eps: c.eps)
            gemm(pass, "gemm glu 768x768", x: (xn, 0), mat: l.convPw1, out: (g, 0), M: T3, N: D, K: D)
            e = pass.begin("dwconv_silu")
            e.setComputePipelineState(encRefs.dwconvSilu)
            e.setBuffer(g, offset: 0, index: 0)
            e.setBuffer(convW, offset: l.convDwW, index: 1)
            e.setBuffer(model.buffer, offset: l.convDwB, index: 2)
            e.setBuffer(g2, offset: 0, index: 3)
            e.setBytes(&tBytes, length: 4, index: 4)
            e.dispatchThreadgroups(MTLSize(width: D / 256, height: (T3 + 3) / 4, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
            gemm(pass, "gemm residual 768x768", x: (g2, 0), mat: l.convPw2, out: (x, 0), M: T3, N: D, K: D)
            // feed-forward 2 (half step)
            rmsnorm(pass, x: x, wOff: l.normFF2, y: xn, rows: T3, D: D, eps: c.eps)
            gemm(pass, "gemm swiglu 2304x768", x: (xn, 0), mat: l.ff2Gu, out: (h, 0), M: T3, N: F, K: D)
            gemm(pass, "gemm residual 768x2304", x: (h, 0), mat: l.ff2Down, out: (x, 0), M: T3, N: D, K: F, scale: 0.5)
            heads?.capture(pass, layer: i, x: x, rows: T3)
        }
        rmsnorm(pass, x: x, wOff: encRefs.encOutNorm, y: enc, rows: T3, D: D, eps: c.eps)
    }

    /// Cross-attention keys and values for every decoder layer from the encoder's output in `enc` (T3 rows), once per
    /// clip: one merged GEMM, then the key norm and a transpose into the head-first layout the decoder reads.
    private func encodeCrossKV(_ pass: Pass, from enc: MTLBuffer, T3: Int) {
        let D = cfg.encoder.dim, dc = cfg.decoder, DD = dc.dim
        gemm(pass, "gemm store \(dc.layers * 2 * DD)x\(D)", x: (enc, 0), mat: encRefs.crossKV, out: (sub0, 0), M: T3, N: dc.layers * 2 * DD, K: D)
        let e = pass.begin("cross_kv_norm_transpose")
        e.setComputePipelineState(encRefs.crossKVNormTranspose)
        e.setBuffer(sub0, offset: 0, index: 0)
        e.setBuffer(crossKNW, offset: 0, index: 1)
        e.setBuffer(crossKV, offset: 0, index: 2)
        var ckvParams = (Int32(T3), Int32(maxT3), Int32(dc.layers), Int32(dc.heads), Float(dc.eps))
        e.setBytes(&ckvParams, length: 20, index: 3)
        e.dispatchThreadgroups(MTLSize(width: T3, height: dc.layers, depth: 1),
                               threadsPerThreadgroup: MTLSize(width: 32 * dc.heads, height: 1, depth: 1))
        // reset the self-attention cache is unnecessary: positions are written before they are read
    }

    private func initIndirectArgs(idle: Bool) {
        let dc = cfg.decoder, DD = dc.dim
        let qkvN = (dc.heads + 2 * dc.kv_heads) * dc.head_dim
        let l0 = dec.layers[0]
        func grid(_ N: Int, _ pg: Int) -> UInt32 { UInt32((N + pg - 1) / pg) }
        let widths: [UInt32] = [
            grid(qkvN, l0.qkv.perGroup),
            UInt32(dec.selfAttnOneGroups),
            grid(DD, l0.selfO.perGroup),
            grid(DD, l0.crossQ.perGroup),
            UInt32(dc.heads),
            grid(DD, l0.crossO.perGroup),
            grid(dc.ffn, l0.gateUp.perGroup),
            grid(DD, l0.down.perGroup),
            grid(dc.vocab, dec.head.perGroup),
            1
        ]
        let p = indirectArgs.contents().assumingMemoryBound(to: UInt32.self)
        for (i, w) in widths.enumerated() {
            p[i * 3] = idle ? 0 : w
            p[i * 3 + 1] = idle ? 0 : 1
            p[i * 3 + 2] = idle ? 0 : 1
        }
    }

    /// x = embeddings of the prompt's tokens, one row each (later steps load theirs in dec_next).
    private func encodeEmbedding(_ pass: Pass, rows: Int) {
        var M = Int32(rows)
        let e = pass.begin("dec_embed")
        e.setComputePipelineState(dec.embedRow)
        e.setBuffer(model.buffer, offset: dec.embed, index: 0)
        e.setBuffer(tokens, offset: 0, index: 1)
        e.setBuffer(xd, offset: 0, index: 2)
        e.setBuffer(state, offset: 0, index: 3)
        e.setBytes(&M, length: 4, index: 4)
        e.dispatchThreads(MTLSize(width: rows * cfg.decoder.dim, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
    }

    /// `count` decoder steps, the first feeding `firstRows` tokens (the prompt) and the rest one each. Every kernel reads
    /// the position from `state`, so the CPU needs to know nothing about where decoding has got to.
    private func encodeSteps(_ pass: Pass, count: Int, S: Int, firstRows: Int) {
        let dc = cfg.decoder, DD = dc.dim
        let qkvN = (dc.heads + 2 * dc.kv_heads) * dc.head_dim
        var sBytes = Int32(S), eps = Float(dc.eps), maxT3Bytes = Int32(maxT3)
        var numHeadPairs = Int32((dc.vocab + dec.head.perGroup - 1) / dec.head.perGroup)
        var numIndirect = Int32(10)
        let selfAttnSize = MTLSize(width: dec.selfAttnThreads, height: 1, depth: 1)
        let selfAttnOneSize = MTLSize(width: dec.selfAttnOneThreads, height: 1, depth: 1)
        let crossAttnSize = MTLSize(width: dec.crossAttnThreads, height: 1, depth: 1)
        var bound = BoundState()
        for step in 0..<count {
            let rows = step == 0 ? firstRows : 1
            var M = Int32(rows)
            let heads = MTLSize(width: dc.heads, height: rows, depth: 1)
            for l in dec.layers {
                gemv(pass, "gemv qkv (norm)", l.qkv, x: xd, out: dqkv, N: qkvN, K: DD, rows: rows, norm: l.inputNorm, indirectSlot: 0, bound: &bound)
                var e: MTLComputeCommandEncoder
                if rows == 1 {
                    e = pass.begin("dec_self_attn (one)")
                    e.setComputePipelineState(dec.selfAttnOne)
                } else {
                    e = pass.begin("dec_prep")
                    e.setComputePipelineState(dec.prep)
                }
                bound.bind(e, dqkv, offset: 0, index: 0)
                bound.bind(e, model.buffer, offset: l.qNorm, index: 1)
                bound.bind(e, model.buffer, offset: l.kNorm, index: 2)
                bound.bind(e, decCosSin, offset: 0, index: 3)
                bound.bind(e, cacheK, offset: l.cache, index: 4)
                bound.bind(e, cacheV, offset: l.cache, index: 5)
                bound.bind(e, state, offset: 0, index: 6)
                bound.bytes(e, &eps, length: 4, index: 7)
                if rows == 1 {
                    bound.bind(e, dah, offset: 0, index: 8)
                    e.dispatchThreadgroups(indirectBuffer: indirectArgs, indirectBufferOffset: 1 * 12,
                                           threadsPerThreadgroup: selfAttnOneSize)
                } else {
                    bound.bytes(e, &M, length: 4, index: 8)
                    e.dispatchThreadgroups(MTLSize(width: dc.heads + dc.kv_heads, height: rows, depth: 1),
                                           threadsPerThreadgroup: MTLSize(width: 32, height: 1, depth: 1))
                    e = pass.begin("dec_self_attn")
                    e.setComputePipelineState(dec.selfAttn)
                    bound.bind(e, dqkv, offset: 0, index: 0)
                    bound.bind(e, cacheK, offset: l.cache, index: 1)
                    bound.bind(e, cacheV, offset: l.cache, index: 2)
                    bound.bind(e, dah, offset: 0, index: 3)
                    bound.bind(e, state, offset: 0, index: 4)
                    bound.bytes(e, &M, length: 4, index: 5)
                    e.dispatchThreadgroups(heads, threadsPerThreadgroup: selfAttnSize)
                }
                gemv(pass, "gemv self.o", l.selfO, x: dah, out: xd, N: DD, K: DD, rows: rows, indirectSlot: 2, bound: &bound)
                gemv(pass, "gemv cross.q (norm)", l.crossQ, x: xd, out: dq, N: DD, K: DD, rows: rows, norm: l.crossNorm, indirectSlot: 3, bound: &bound)
                e = pass.begin("dec_cross_attn")
                e.setComputePipelineState(dec.crossAttn)
                bound.bind(e, dq, offset: 0, index: 0)
                bound.bind(e, model.buffer, offset: l.crossQNorm, index: 1)
                bound.bind(e, crossKV, offset: l.crossKV, index: 2)
                bound.bind(e, dah, offset: 0, index: 3)
                bound.bind(e, state, offset: 0, index: 4)
                bound.bytes(e, &sBytes, length: 4, index: 5)
                bound.bytes(e, &eps, length: 4, index: 6)
                bound.bytes(e, &maxT3Bytes, length: 4, index: 7)
                if rows == 1 {
                    e.dispatchThreadgroups(indirectBuffer: indirectArgs, indirectBufferOffset: 4 * 12,
                                           threadsPerThreadgroup: crossAttnSize)
                } else {
                    e.dispatchThreadgroups(heads, threadsPerThreadgroup: crossAttnSize)
                }
                gemv(pass, "gemv cross.o", l.crossO, x: dah, out: xd, N: DD, K: DD, rows: rows, indirectSlot: 5, bound: &bound)
                gemv(pass, "gemv gate-up (norm)", l.gateUp, x: xd, out: dh, N: dc.ffn, K: DD, rows: rows, norm: l.mlpNorm, indirectSlot: 6, bound: &bound)
                gemv(pass, "gemv down", l.down, x: dh, out: xd, N: DD, K: dc.ffn, rows: rows, indirectSlot: 7, bound: &bound)
            }
            // only the last row's next token matters
            gemv(pass, "gemv head (norm)", dec.head, x: xd, xOffset: (rows - 1) * DD * 4, out: logits, N: dc.vocab, K: DD, rows: 1,
                 norm: dec.finalNorm, indirectSlot: (rows == 1 ? 8 : -1), bound: &bound)
            let e = pass.begin("dec_next")
            e.setComputePipelineState(dec.next)
            bound.bind(e, logits, offset: 0, index: 0)
            bound.bind(e, tokens, offset: 0, index: 1)
            bound.bind(e, state, offset: 0, index: 2)
            bound.bytes(e, &numHeadPairs, length: 4, index: 3)
            bound.bind(e, model.buffer, offset: dec.embed, index: 4)
            bound.bind(e, xd, offset: 0, index: 5)
            bound.bind(e, indirectArgs, offset: 0, index: 6)
            bound.bytes(e, &numIndirect, length: 4, index: 7)
            if rows == 1 {
                e.dispatchThreadgroups(indirectBuffer: indirectArgs, indirectBufferOffset: 9 * 12,
                                       threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
            } else {
                e.dispatchThreadgroups(MTLSize(width: 1, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
            }
        }
    }

    /// Compiles every pipeline up front so the first transcription doesn't pay for it.
    private func warmPipelines() throws {
        let encQ8 = model.entries["enc.0.ff1.gu.w"]?.dtype == "i8"
        let D = cfg.encoder.dim, F = cfg.encoder.ffn
        let shapes: [(N: Int, K: Int, epi: Epi, bias: Bool, q8: Bool)] = [
            (256, 256, .silu, true, false), (D, 4096, .float, true, false),
            (F, D, .swiglu, true, encQ8), (D, F, .residual, true, encQ8), (3 * D, D, .store, false, encQ8),
            (D, D, .residual, true, encQ8), (D, D, .glu, true, encQ8),
            (cfg.decoder.layers * 2 * cfg.decoder.dim, D, .store, false, false),
        ]
        for shape in shapes {
            let prefix = shape.q8 ? "gemm_q8" : "gemm"
            for M in [38, 75, 138, 400, 4600] {
                if let sk = Engine.gemmSplitK(M: M, N: shape.N, K: shape.K, epi: shape.epi) {
                    _ = try gpu.pipeline("\(prefix)_splitk\(sk.sk)_\(sk.tm)x\(sk.tn)_\(sk.sgs)", ints: [0: shape.epi.rawValue], bools: [1: shape.bias])
                    _ = try gpu.pipeline("gemm_splitk\(sk.sk)_reduce", ints: [0: shape.epi.rawValue], bools: [1: shape.bias, 8: shape.q8])
                } else {
                    let (tm, tn, sgs) = Engine.gemmTile(M: M, N: shape.N, K: shape.K, paired: shape.epi == .swiglu || shape.epi == .glu)
                    _ = try gpu.pipeline("\(prefix)_\(tm)x\(tn)_\(sgs)", ints: [0: shape.epi.rawValue], bools: [1: shape.bias])
                }
            }
        }
        for name in ["rmsnorm_rows", "qk_norm_rope96", "attn_enc", "dwconv_silu", "sub_conv0", "sub_dw",
                     "mel_frames", "mel_stats", "cross_kv_norm_transpose", "quantize_rows", "quantize_rows_q4",
                     "dec_prep", "dec_self_attn", "dec_self_attn_one", "dec_cross_attn", "dec_next", "dec_embed"] {
            _ = try gpu.pipeline(name)
        }
    }
}
