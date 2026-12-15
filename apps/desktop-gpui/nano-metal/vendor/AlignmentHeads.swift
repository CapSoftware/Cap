import Foundation
import Metal

/// The model's two word timestamp heads on the GPU, as transformers' `CohereAsrV2AlignmentHead` computes them: the word
/// timestamp (CTC) head on the output of encoder block 8, per encoder frame (80 ms), and the word boundary head on block
/// 18 and the log-mel features, per spectrogram frame (10 ms). They read the encoder pass that transcribes, so they cost
/// only their own small multiplies. Made the first time timestamps are asked for; until then nothing here exists.
final class AlignmentHeads {
    struct Config: Decodable {
        let ctc_layer, boundary_layer, classes, blank, hidden, kernel, subsampling, window, min_duration: Int
        let dilations: [Int]
        let penalty, norm_eps: Double
    }
    private struct Index: Decodable {
        struct Inner: Decodable { let align: Config? }
        let config: Inner
    }

    let config: Config
    private let model: Model
    private let library: MTLLibrary
    private let capturePipe, lsePipe, expandPipe, melColsPipe, statsPartialPipe, statsFinalPipe, normColsPipe, geluPipe,
                classifyPipe: MTLComputePipelineState

    // GPU buffers, sized for the longest chunk the engine transcribes
    let h8: MTLBuffer, h18: MTLBuffer
    private let encProj, hb, cols, g, gh, partial, stats: MTLBuffer
    /// Word timestamp head: logits [frames, classes] and each frame's log-sum-exp, read on the CPU.
    let logits, lse: MTLBuffer
    /// Word boundary head: (start, end) logits per spectrogram frame, read on the CPU.
    let bounds: MTLBuffer

    private struct Gemm { let pipeline: MTLComputePipelineState; let tm, tn, sgs: Int }
    private let ctcGemm, encGemm: (small: Gemm, large: Gemm)
    private let melGemm, convGemm, pwGemm: (small: Gemm, large: Gemm)
    private struct Block { let normW, normB, convW, convB, pwW, pwB: Int; let dilation: Int }
    private let blocks: [Block]
    private let ctcW, ctcB, encW, encB, sub, melW, melB, clsW, clsB: Int

    init(gpu: GPU, model: Model) throws {
        guard let align = try JSONDecoder().decode(Index.self, from: capMetadata(model.folder.appendingPathComponent("index.json"), .index)).config.align,
              model.entries["align.ctc.w"] != nil else {
            throw EngineError.badModel("this export has no word timestamp heads; run tools/export.py again")
        }
        guard align.hidden == 256, align.kernel == 5, align.subsampling == 8, align.dilations.count == 4,
              model.config.encoder.dim == 768, model.config.mel.bins == 128 else {
            throw EngineError.badModel("the word timestamp heads have a shape the kernels don't expect")
        }
        config = align
        self.model = model
        let device = gpu.device
        let library = try device.makeLibrary(source: capAlignment, options: capCompileOptions())
        self.library = library
        func pipe(_ name: String) throws -> MTLComputePipelineState {
            try device.makeComputePipelineState(function: capRequire(library.makeFunction(name: name)))
        }
        capturePipe = try pipe("align_capture")
        lsePipe = try pipe("align_lse")
        expandPipe = try pipe("align_expand")
        melColsPipe = try pipe("align_mel_cols")
        statsPartialPipe = try pipe("align_stats_partial")
        statsFinalPipe = try pipe("align_stats_final")
        normColsPipe = try pipe("align_norm_cols")
        geluPipe = try pipe("align_gelu")
        classifyPipe = try pipe("align_classify")

        // EPI_FLOAT = 5, EPI_RESIDUAL = 4 (Kernels.metal); every multiply here has a bias.
        func gemm(_ tm: Int, _ tn: Int, _ sgs: Int, epi: Int32) throws -> Gemm {
            Gemm(pipeline: try gpu.pipeline("gemm_\(tm)x\(tn)_\(sgs)", ints: [0: epi], bools: [1: true]), tm: tm, tn: tn, sgs: sgs)
        }
        ctcGemm = (try gemm(16, 128, 4, epi: 5), try gemm(32, 128, 4, epi: 5))
        encGemm = (try gemm(16, 32, 2, epi: 5), try gemm(32, 32, 4, epi: 5))
        // Avoid 16x32/4 with EPI_RESIDUAL (#7): 4 simdgroups overlap output elements and race on R += y.
        melGemm = (try gemm(16, 32, 2, epi: 4), try gemm(64, 64, 8, epi: 4))
        convGemm = (try gemm(16, 32, 4, epi: 5), try gemm(64, 64, 8, epi: 5))
        pwGemm = (try gemm(16, 32, 2, epi: 4), try gemm(64, 64, 8, epi: 4))

        let maxFrames = Int(Engine.maxClipSeconds * 16000) / model.config.mel.hop + 1
        let maxT3 = (maxFrames + 7) / 8 + 1
        let D = model.config.encoder.dim, H = align.hidden
        func shared(_ n: Int) throws -> MTLBuffer { try capBuffer(device, n, .storageModeShared) }
        func priv(_ n: Int) throws -> MTLBuffer { try capBuffer(device, n, .storageModePrivate) }
        h8 = try priv(maxT3 * D * 2)
        h18 = try priv(maxT3 * D * 2)
        logits = try shared(maxT3 * align.classes * 4)
        lse = try shared(maxT3 * 4)
        encProj = try priv(maxT3 * H * 4)
        hb = try priv(maxFrames * H * 4)
        cols = try priv(maxFrames * H * align.kernel * 2)
        g = try priv(maxFrames * H * 4)
        gh = try priv(maxFrames * H * 2)
        partial = try priv((maxFrames * H + 4095) / 4096 * 16)
        stats = try priv(16)
        bounds = try shared(maxFrames * 8)

        ctcW = model.offset("align.ctc.w"); ctcB = model.offset("align.ctc.b")
        encW = model.offset("align.proj.enc.w"); encB = model.offset("align.proj.enc.b")
        sub = model.offset("align.proj.sub")
        melW = model.offset("align.proj.mel.w"); melB = model.offset("align.proj.mel.b")
        clsW = model.offset("align.cls.w"); clsB = model.offset("align.cls.b")
        blocks = align.dilations.enumerated().map { i, d in
            let o = "align.wb.\(i)."
            return Block(normW: model.offset(o + "norm.w"), normB: model.offset(o + "norm.b"), convW: model.offset(o + "conv.w"),
                         convB: model.offset(o + "conv.b"), pwW: model.offset(o + "pw.w"), pwB: model.offset(o + "pw.b"), dilation: d)
        }
    }

    /// Keeps the encoder's residual stream after block `layer` if a head reads it (call after every block).
    func capture(_ pass: Pass, layer: Int, x: MTLBuffer, rows: Int, rowOffset: Int = 0) {
        guard layer == config.ctc_layer || layer == config.boundary_layer else { return }
        let e = pass.begin("align capture")
        e.setComputePipelineState(capturePipe)
        e.setBuffer(x, offset: 0, index: 0)
        e.setBuffer(layer == config.ctc_layer ? h8 : h18, offset: 0, index: 1)
        var n4 = UInt32(rows * model.config.encoder.dim / 4)
        var offset4 = UInt32(rowOffset * model.config.encoder.dim / 4)
        e.setBytes(&n4, length: 4, index: 2)
        e.setBytes(&offset4, length: 4, index: 3)
        e.dispatchThreads(MTLSize(width: Int(n4), height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
    }

    /// Both heads, for a chunk of `T` spectrogram frames and `T3` encoder frames, after the encoder (and `capture`), in
    /// the same pass: their outputs are ready once the chunk's encoder command buffer completes. `mel` is the raw
    /// log-mel [T, 128] and `melStats` its per-bin (mean, 1 / (std + eps)). (A second command queue that ran them
    /// alongside the decoder was no faster on short clips and slower on long ones.)
    func encode(_ pass: Pass, T: Int, T3: Int, mel: MTLBuffer, melStats: MTLBuffer) {
        let D = model.config.encoder.dim, H = config.hidden, C = config.classes
        let w = model.buffer
        func gemm(_ label: String, _ choice: (small: Gemm, large: Gemm), x: MTLBuffer, w wOff: Int, b bOff: Int, out: MTLBuffer,
                  M: Int, N: Int, K: Int) {
            let g = M <= 200 ? choice.small : choice.large
            var params = (Int32(M), Int32(N), Int32(K), Float(1))
            let e = pass.begin(label)
            e.setComputePipelineState(g.pipeline)
            e.setBuffer(x, offset: 0, index: 0)
            e.setBuffer(w, offset: wOff, index: 1)
            e.setBuffer(w, offset: bOff, index: 2)
            e.setBuffer(out, offset: 0, index: 3)
            e.setBytes(&params, length: 16, index: 4)
            e.dispatchThreadgroups(MTLSize(width: (N + g.tn - 1) / g.tn, height: (M + g.tm - 1) / g.tm, depth: 1),
                                   threadsPerThreadgroup: MTLSize(width: 32 * g.sgs, height: 1, depth: 1))
        }
        func grid(_ e: MTLComputeCommandEncoder, _ width: Int, _ height: Int) {
            e.dispatchThreads(MTLSize(width: width, height: height, depth: 1),
                              threadsPerThreadgroup: MTLSize(width: min(width, 64), height: 4, depth: 1))
        }

        // word timestamp (CTC) head
        gemm("align ctc", ctcGemm, x: h8, w: ctcW, b: ctcB, out: logits, M: T3, N: C, K: D)
        var e = pass.begin("align lse")
        e.setComputePipelineState(lsePipe)
        e.setBuffer(logits, offset: 0, index: 0)
        e.setBuffer(lse, offset: 0, index: 1)
        var classes = Int32(C)
        e.setBytes(&classes, length: 4, index: 2)
        e.dispatchThreadgroups(MTLSize(width: T3, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))

        // word boundary head: the projector
        gemm("align boundary", encGemm, x: h18, w: encW, b: encB, out: encProj, M: T3, N: H, K: D)
        e = pass.begin("align boundary")
        e.setComputePipelineState(expandPipe)
        e.setBuffer(encProj, offset: 0, index: 0)
        e.setBuffer(w, offset: sub, index: 1)
        e.setBuffer(hb, offset: 0, index: 2)
        var dims = SIMD2<Int32>(Int32(T), Int32(H))
        e.setBytes(&dims, length: 8, index: 3)
        grid(e, H, T)
        e = pass.begin("align boundary")
        e.setComputePipelineState(melColsPipe)
        e.setBuffer(mel, offset: 0, index: 0)
        e.setBuffer(melStats, offset: 0, index: 1)
        e.setBuffer(cols, offset: 0, index: 2)
        var frames = Int32(T)
        e.setBytes(&frames, length: 4, index: 3)
        grid(e, 5 * 128, T)
        gemm("align boundary", melGemm, x: cols, w: melW, b: melB, out: hb, M: T, N: H, K: 5 * 128)

        // the residual blocks
        let groups = (T * H + 4095) / 4096
        for block in blocks {
            e = pass.begin("align boundary")
            e.setComputePipelineState(statsPartialPipe)
            e.setBuffer(hb, offset: 0, index: 0)
            e.setBuffer(partial, offset: 0, index: 1)
            var n = Int32(T * H)
            e.setBytes(&n, length: 4, index: 2)
            e.dispatchThreadgroups(MTLSize(width: groups, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
            e = pass.begin("align boundary")
            e.setComputePipelineState(statsFinalPipe)
            e.setBuffer(partial, offset: 0, index: 0)
            e.setBuffer(stats, offset: 0, index: 1)
            var gCount = Int32(groups), eps = Float(config.norm_eps)
            e.setBytes(&gCount, length: 4, index: 2)
            e.setBytes(&eps, length: 4, index: 3)
            e.dispatchThreadgroups(MTLSize(width: 1, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
            e = pass.begin("align boundary")
            e.setComputePipelineState(normColsPipe)
            e.setBuffer(hb, offset: 0, index: 0)
            e.setBuffer(stats, offset: 0, index: 1)
            e.setBuffer(w, offset: block.normW, index: 2)
            e.setBuffer(w, offset: block.normB, index: 3)
            e.setBuffer(cols, offset: 0, index: 4)
            var td = SIMD2<Int32>(Int32(T), Int32(block.dilation))
            e.setBytes(&td, length: 8, index: 5)
            grid(e, 5 * H / 4, T)
            gemm("align boundary", convGemm, x: cols, w: block.convW, b: block.convB, out: g, M: T, N: H, K: 5 * H)
            e = pass.begin("align boundary")
            e.setComputePipelineState(geluPipe)
            e.setBuffer(g, offset: 0, index: 0)
            e.setBuffer(gh, offset: 0, index: 1)
            var n4 = UInt32(T * H / 4)
            e.setBytes(&n4, length: 4, index: 2)
            e.dispatchThreads(MTLSize(width: Int(n4), height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
            gemm("align boundary", pwGemm, x: gh, w: block.pwW, b: block.pwB, out: hb, M: T, N: H, K: H)
        }
        e = pass.begin("align boundary")
        e.setComputePipelineState(classifyPipe)
        e.setBuffer(hb, offset: 0, index: 0)
        e.setBuffer(w, offset: clsW, index: 1)
        e.setBuffer(w, offset: clsB, index: 2)
        e.setBuffer(bounds, offset: 0, index: 3)
        e.setBytes(&frames, length: 4, index: 4)
        e.dispatchThreadgroups(MTLSize(width: T, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 32, height: 1, depth: 1))
    }
}
