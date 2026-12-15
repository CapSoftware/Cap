import Accelerate
import Foundation
import Metal

struct StreamFallback: Error {}

let capNanoStreamFallbackMarker = "__cap_nano_stream_fallback__"

struct StreamMetrics: Codable {
    var mode: String
    var audioSamples: Int
    var windowSamples: Int
    var trimSamples: Int
    var totalFrames: Int
    var encodedFrames: Int
    var reusedFrames: Int
    var decodedTokens: Int
    var reusedTokens: Int
    var wallMs: Double
    var encoderGpuMs: Double
    var decoderGpuMs: Double
    var alignMs: Double
}

struct StreamResult {
    var words: [Engine.Word]
    var weakAlignment: Bool
    var metrics: StreamMetrics
}

struct StreamResponse: Encodable {
    let words: [Engine.Word]
    let weakAlignment: Bool
    let metrics: StreamMetrics
}

private struct EncCopyParams {
    var srcRow: Int32
    var rows: Int32
    var D: Int32
    var pad: Int32
}

private struct EncKVParams {
    var rows: Int32
    var dstRow: Int32
    var layerOffset: Int32
    var maxT3: Int32
    var pad: Int32
}

private struct AttnTailParams {
    var tails: Int32
    var total: Int32
    var layerOffset: Int32
    var pad: Int32
}

private struct DWTailParams {
    var rows: Int32
    var start: Int32
    var pad0: Int32
    var pad1: Int32
}

private struct GStoreParams {
    var rows: Int32
    var dstRow: Int32
    var pad0: Int32
    var pad1: Int32
}

private struct CrossKVAppendParams {
    var Ttail: Int32
    var dst0: Int32
    var maxT3: Int32
    var L: Int32
    var H: Int32
    var eps: Float
    var pad0: Int32
    var pad1: Int32
}

final class StreamingSession {
    static let maxAudioSamples = 30 * 16000
    static let tokenRollback = 20
    static let refreshSamples = 12 * 16000

    let engine: Engine
    let encK: MTLBuffer
    let encV: MTLBuffer
    let gLast: MTLBuffer
    let crossKV: MTLBuffer
    let h8: MTLBuffer
    let h18: MTLBuffer
    let decK: MTLBuffer
    let decV: MTLBuffer
    let xTail: MTLBuffer
    let streamStats: MTLBuffer

    private let copyRowsPipe: MTLComputePipelineState
    private let kvAppendPipe: MTLComputePipelineState
    private let attnTailPipe: MTLComputePipelineState
    private let dwTailPipe: MTLComputePipelineState
    private let gUpdatePipe: MTLComputePipelineState
    private let crossKVAppendPipe: MTLComputePipelineState

    private var audio: [Float] = []
    private var language: String = ""
    private var prefixT3 = 0
    private var primed = false
    private var statsFrozen = false
    private var lastRefreshAudioCount = 0
    private var genIds: [Int] = []
    private var lastDecodeValid = false
    private var lastReqTrim = -1
    private var lastReqLength = -1
    private var lastWords: [Engine.Word] = []
    private var lastWeak = false
    private var lastText = ""
    private var lastAlignError: String?

    init(engine: Engine) throws {
        self.engine = engine
        let device = engine.gpu.device
        let c = engine.cfg.encoder
        let dc = engine.cfg.decoder
        let L = c.layers, D = c.dim, maxT3 = engine.maxT3
        encK = try capBuffer(device, L * maxT3 * D * 2, .storageModePrivate)
        encV = try capBuffer(device, L * maxT3 * D * 2, .storageModePrivate)
        gLast = try capBuffer(device, L * maxT3 * D * 2, .storageModeShared)
        crossKV = try capBuffer(device, dc.layers * maxT3 * 2 * dc.dim * 2, .storageModePrivate)
        h8 = try capBuffer(device, maxT3 * D * 2, .storageModePrivate)
        h18 = try capBuffer(device, maxT3 * D * 2, .storageModePrivate)
        decK = try capBuffer(device, dc.layers * dc.kv_heads * engine.maxLen * dc.head_dim * 2, .storageModePrivate)
        decV = try capBuffer(device, dc.layers * dc.kv_heads * engine.maxLen * dc.head_dim * 2, .storageModePrivate)
        xTail = try capBuffer(device, maxT3 * D * 4, .storageModePrivate)
        streamStats = try capBuffer(device, 128 * 8, .storageModeShared)
        copyRowsPipe = try engine.gpu.pipeline("enc_copy_rows_f32")
        kvAppendPipe = try engine.gpu.pipeline("enc_kv_append")
        attnTailPipe = try engine.gpu.pipeline("attn_enc_tail")
        dwTailPipe = try engine.gpu.pipeline("dwconv_silu_tail")
        gUpdatePipe = try engine.gpu.pipeline("enc_g_store")
        crossKVAppendPipe = try engine.gpu.pipeline("cross_kv_append")
    }

    private func reset(audio samples: [Float], language: String) {
        audio = samples
        self.language = language
        prefixT3 = 0
        primed = false
        statsFrozen = false
        lastRefreshAudioCount = 0
        genIds = []
        lastDecodeValid = false
        lastReqTrim = -1
        lastReqLength = -1
        lastWords = []
        lastWeak = false
        lastText = ""
        lastAlignError = nil
        memset(gLast.contents(), 0, gLast.length)
    }

    private func starts(with request: [Float], prefix: [Float]) -> Bool {
        guard request.count >= prefix.count else { return false }
        return request.withUnsafeBufferPointer { a in
            prefix.withUnsafeBufferPointer { b in
                memcmp(a.baseAddress!, b.baseAddress!, prefix.count * MemoryLayout<Float>.stride) == 0
            }
        }
    }

    private func frames(_ samples: Int) -> (T: Int, T1: Int, T2: Int, T3: Int) {
        let hop = engine.cfg.mel.hop
        let T = samples / hop
        let T1 = (T - 1) / 2 + 1
        let T2 = (T1 - 1) / 2 + 1
        let T3 = (T2 - 1) / 2 + 1
        return (T, T1, T2, T3)
    }

    private func encodeSubsampler(_ pass: Pass, T: Int, T1: Int, T2: Int, T3: Int, melOffset: Int, stats: MTLBuffer) {
        let e0 = engine
        let c = e0.cfg.encoder, D = c.dim
        let refs = e0.encRefs!
        var e = pass.begin("sub_conv0")
        e.setComputePipelineState(refs.subConv0)
        e.setBuffer(e0.melBuf, offset: melOffset, index: 0)
        e.setBuffer(e0.convW, offset: refs.subConv0W, index: 1)
        e.setBuffer(e0.model.buffer, offset: refs.subConv0B, index: 2)
        e.setBuffer(e0.sub0, offset: 0, index: 3)
        var d2 = SIMD2<Int32>(Int32(T), Int32(T1))
        e.setBytes(&d2, length: 8, index: 4)
        e.setBuffer(stats, offset: 0, index: 5)
        e.dispatchThreadgroups(MTLSize(width: 1, height: 16, depth: T1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))

        func dw(_ input: MTLBuffer, _ output: MTLBuffer, Ti: Int, To: Int, Fi: Int, wOff: Int, bOff: Int) {
            e = pass.begin("sub_dw")
            e.setComputePipelineState(refs.subDw)
            e.setBuffer(input, offset: 0, index: 0)
            e.setBuffer(e0.convW, offset: wOff, index: 1)
            e.setBuffer(e0.model.buffer, offset: bOff, index: 2)
            e.setBuffer(output, offset: 0, index: 3)
            var d3 = SIMD3<Int32>(Int32(Ti), Int32(To), Int32(Fi))
            e.setBytes(&d3, length: 16, index: 4)
            e.dispatchThreadgroups(MTLSize(width: 1, height: (Fi / 2) / 4, depth: To), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
        }
        dw(e0.sub0, e0.sub1, Ti: T1, To: T2, Fi: 64, wOff: refs.subDw1W, bOff: refs.subDw1B)
        e0.gemm(pass, "gemm silu 256x256", x: (e0.sub1, 0), mat: refs.subPw1, out: (e0.sub1p, 0), M: T2 * 32, N: 256, K: 256)
        dw(e0.sub1p, e0.sub2, Ti: T2, To: T3, Fi: 32, wOff: refs.subDw2W, bOff: refs.subDw2B)
        e0.gemm(pass, "gemm silu 256x256", x: (e0.sub2, 0), mat: refs.subPw2, out: (e0.sub2p, 0), M: T3 * 16, N: 256, K: 256)
        e0.gemm(pass, "gemm float 768x4096", x: (e0.sub2p, 0), mat: refs.subOut, out: (e0.x, 0), M: T3, N: D, K: 4096)
    }

    func run(request: [Float], language: String) throws -> StreamResult {
        let wallStart = Date()
        let engine = self.engine
        let hop = engine.cfg.mel.hop
        let duration = Double(request.count) / 16000.0

        func emptyMetrics(_ mode: String) -> StreamMetrics {
            StreamMetrics(mode: mode, audioSamples: audio.count, windowSamples: request.count, trimSamples: 0,
                          totalFrames: 0, encodedFrames: 0, reusedFrames: 0, decodedTokens: 0, reusedTokens: 0,
                          wallMs: Date().timeIntervalSince(wallStart) * 1000, encoderGpuMs: 0, decoderGpuMs: 0, alignMs: 0)
        }

        if Engine.peakAmplitude(request[...]) < Engine.silencePeakThreshold {
            reset(audio: request, language: language)
            return StreamResult(words: [], weakAlignment: false, metrics: emptyMetrics("silent"))
        }
        if request.count > StreamingSession.maxAudioSamples {
            throw StreamFallback()
        }

        let trim = 0
        var cached = false
        var cold = true
        var previousCount = 0
        if primed && language == self.language && !audio.isEmpty {
            let old = audio
            if request.count == old.count && starts(with: request, prefix: old) {
                if lastReqTrim == 0 && lastReqLength == request.count {
                    cached = true
                } else {
                    throw StreamFallback()
                }
            } else if request.count > old.count && starts(with: request, prefix: old) {
                previousCount = old.count
                audio = request
                cold = false
            } else {
                throw StreamFallback()
            }
        } else {
            reset(audio: request, language: language)
        }

        if cached {
            var metrics = emptyMetrics("cached")
            let fr = frames(audio.count)
            metrics.totalFrames = fr.T3
            metrics.reusedFrames = prefixT3
            metrics.audioSamples = audio.count
            metrics.trimSamples = trim
            return StreamResult(words: lastWords, weakAlignment: lastWeak, metrics: metrics)
        }

        let fr = frames(audio.count)
        let T = fr.T, T1 = fr.T1, T2 = fr.T2, T3 = fr.T3
        if T < 2 {
            throw StreamFallback()
        }
        if T3 > engine.maxT3 || T1 > engine.maxT1 || T2 > engine.maxT2 || T > engine.maxFrames {
            throw StreamFallback()
        }
        if !cold && T3 <= prefixT3 {
            reset(audio: request, language: language)
            cold = true
        }
        let fr2 = frames(audio.count)
        let T_final = fr2.T
        let T3_final = fr2.T3
        let recomputeFrames = 60
        let refresh = !cold && audio.count - lastRefreshAudioCount >= StreamingSession.refreshSamples
        let p3 = (cold || refresh) ? 0 : min(prefixT3, max(0, T3_final - recomputeFrames))
        let tailT3 = T3_final - p3
        if tailT3 <= 0 {
            throw StreamFallback()
        }
        _ = (T, T1, T2, T3)
        let Tt = T_final
        let T3t = T3_final

        let prompt = engine.cfg.prompts[language]?["verbatim"]
        guard let prompt else {
            let supported = engine.cfg.prompts.keys.sorted().joined(separator: ", ")
            throw EngineError.badModel("unsupported language '\(language)' (exported: \(supported)). Re-run tools/export.py.")
        }

        if engine.alignment == nil {
            engine.alignment = (try AlignmentHeads(gpu: engine.gpu, model: engine.model), try AlignmentTokenizer(folder: engine.model.folder))
        }
        guard let (heads, tokenizer) = engine.alignment else {
            throw EngineError.badModel("word timing unavailable")
        }

        let c = engine.cfg.encoder, D = c.dim, F = c.ffn
        let dc = engine.cfg.decoder, DD = dc.dim, L = c.layers
        let refs = engine.encRefs!

        audio.withUnsafeBufferPointer { buf in
            var low: Float = -1, high: Float = 1
            let output = engine.audioBuf.contents().assumingMemoryBound(to: Float.self)
            vDSP_vclip(buf.baseAddress!, 1, &low, &high, output, 1, vDSP_Length(audio.count))
        }

        guard let encCb = engine.gpu.queue.makeCommandBuffer() else { throw EngineError.noGPU }
        if p3 > 0 {
            guard let blit = encCb.makeBlitCommandEncoder() else { throw EngineError.noGPU }
            let captureBytes = p3 * D * 2
            blit.copy(from: h8, sourceOffset: 0, to: heads.h8, destinationOffset: 0, size: captureBytes)
            blit.copy(from: h18, sourceOffset: 0, to: heads.h18, destinationOffset: 0, size: captureBytes)
            blit.endEncoding()
        }
        let encPass = try Pass(encCb)
        let recomputeStats = cold || refresh || !statsFrozen
        engine.encodeMel(encPass, samples: audio.count, T: Tt, audio: engine.audioBuf, mel: engine.melBuf, stats: engine.melStats, updateStats: recomputeStats)
        let statsBuffer = recomputeStats ? engine.melStats : streamStats

        let m0 = 8 * max(0, p3 - 2)
        let sliceT = Tt - m0
        let sliceT1 = (sliceT - 1) / 2 + 1
        let sliceT2 = (sliceT1 - 1) / 2 + 1
        let sliceT3 = (sliceT2 - 1) / 2 + 1
        encodeSubsampler(encPass, T: sliceT, T1: sliceT1, T2: sliceT2, T3: sliceT3, melOffset: m0 * 128 * 4, stats: statsBuffer)

        let sliceStartRow = sliceT3 - tailT3
        do {
            let e = encPass.begin("copy x tail")
            e.setComputePipelineState(copyRowsPipe)
            e.setBuffer(engine.x, offset: 0, index: 0)
            e.setBuffer(xTail, offset: 0, index: 1)
            var p = EncCopyParams(srcRow: Int32(sliceStartRow), rows: Int32(tailT3), D: Int32(D), pad: 0)
            e.setBytes(&p, length: MemoryLayout<EncCopyParams>.stride, index: 2)
            e.dispatchThreads(MTLSize(width: tailT3 * D, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
        }

        let layerStride = engine.maxT3 * D
        for (i, l) in refs.layers.enumerated() {
            engine.rmsnorm(encPass, x: xTail, wOff: l.normFF1, y: engine.xn, rows: tailT3, D: D, eps: c.eps)
            engine.gemm(encPass, "stream ff1 gu", x: (engine.xn, 0), mat: l.ff1Gu, out: (engine.h, 0), M: tailT3, N: F, K: D)
            engine.gemm(encPass, "stream ff1 down", x: (engine.h, 0), mat: l.ff1Down, out: (xTail, 0), M: tailT3, N: D, K: F, scale: 0.5)
            engine.rmsnorm(encPass, x: xTail, wOff: l.normSelfAtt, y: engine.xn, rows: tailT3, D: D, eps: c.eps)
            engine.gemm(encPass, "stream attn qkv", x: (engine.xn, 0), mat: l.attnQkv, out: (engine.qkv, 0), M: tailT3, N: 3 * D, K: D)
            engine.normRope96(encPass, buf: (engine.qkv, 0), rows: tailT3, rowStride: 3 * D, qHeads: c.heads, kHeads: c.heads,
                              qOff: 0, kOff: D, qwOff: l.attnQn, kwOff: l.attnKn, rope: true, eps: c.eps, pos0: p3)
            do {
                let e = encPass.begin("enc kv append")
                e.setComputePipelineState(kvAppendPipe)
                e.setBuffer(engine.qkv, offset: 0, index: 0)
                e.setBuffer(encK, offset: 0, index: 1)
                e.setBuffer(encV, offset: 0, index: 2)
                var p = EncKVParams(rows: Int32(tailT3), dstRow: Int32(p3), layerOffset: Int32(i * layerStride), maxT3: Int32(engine.maxT3), pad: 0)
                e.setBytes(&p, length: MemoryLayout<EncKVParams>.stride, index: 3)
                e.dispatchThreads(MTLSize(width: tailT3 * (D / 4), height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
            }
            do {
                let e = encPass.begin("attn tail")
                e.setComputePipelineState(attnTailPipe)
                e.setBuffer(engine.qkv, offset: 0, index: 0)
                e.setBuffer(encK, offset: 0, index: 1)
                e.setBuffer(encV, offset: 0, index: 2)
                e.setBuffer(engine.ah, offset: 0, index: 3)
                var p = AttnTailParams(tails: Int32(tailT3), total: Int32(T3t), layerOffset: Int32(i * layerStride), pad: 0)
                e.setBytes(&p, length: MemoryLayout<AttnTailParams>.stride, index: 4)
                e.dispatchThreadgroups(MTLSize(width: (tailT3 + 31) / 32, height: c.heads, depth: 1), threadsPerThreadgroup: MTLSize(width: 128, height: 1, depth: 1))
            }
            engine.gemm(encPass, "stream attn o", x: (engine.ah, 0), mat: l.attnO, out: (xTail, 0), M: tailT3, N: D, K: D)
            engine.rmsnorm(encPass, x: xTail, wOff: l.normConv, y: engine.xn, rows: tailT3, D: D, eps: c.eps)
            engine.gemm(encPass, "stream conv pw1", x: (engine.xn, 0), mat: l.convPw1, out: (engine.g, 0), M: tailT3, N: D, K: D)
            do {
                let e = encPass.begin("dwconv tail")
                e.setComputePipelineState(dwTailPipe)
                e.setBuffer(gLast, offset: i * layerStride * 2, index: 0)
                e.setBuffer(engine.g, offset: 0, index: 1)
                e.setBuffer(engine.convW, offset: l.convDwW, index: 2)
                e.setBuffer(engine.model.buffer, offset: l.convDwB, index: 3)
                e.setBuffer(engine.g2, offset: 0, index: 4)
                var p = DWTailParams(rows: Int32(tailT3), start: Int32(p3), pad0: 0, pad1: 0)
                e.setBytes(&p, length: MemoryLayout<DWTailParams>.stride, index: 5)
                e.dispatchThreadgroups(MTLSize(width: D / 256, height: (tailT3 + 3) / 4, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
            }
            engine.gemm(encPass, "stream conv pw2", x: (engine.g2, 0), mat: l.convPw2, out: (xTail, 0), M: tailT3, N: D, K: D)
            engine.rmsnorm(encPass, x: xTail, wOff: l.normFF2, y: engine.xn, rows: tailT3, D: D, eps: c.eps)
            engine.gemm(encPass, "stream ff2 gu", x: (engine.xn, 0), mat: l.ff2Gu, out: (engine.h, 0), M: tailT3, N: F, K: D)
            engine.gemm(encPass, "stream ff2 down", x: (engine.h, 0), mat: l.ff2Down, out: (xTail, 0), M: tailT3, N: D, K: F, scale: 0.5)
            heads.capture(encPass, layer: i, x: xTail, rows: tailT3, rowOffset: p3)
            do {
                let e = encPass.begin("g store")
                e.setComputePipelineState(gUpdatePipe)
                e.setBuffer(gLast, offset: i * layerStride * 2, index: 0)
                e.setBuffer(engine.g, offset: 0, index: 1)
                var p = GStoreParams(rows: Int32(tailT3), dstRow: Int32(p3), pad0: 0, pad1: 0)
                e.setBytes(&p, length: MemoryLayout<GStoreParams>.stride, index: 2)
                e.dispatchThreads(MTLSize(width: tailT3 * D, height: 1, depth: 1), threadsPerThreadgroup: MTLSize(width: 256, height: 1, depth: 1))
            }
        }
        engine.rmsnorm(encPass, x: xTail, wOff: refs.encOutNorm, y: engine.enc, rows: tailT3, D: D, eps: c.eps)
        engine.gemm(encPass, "stream cross kv", x: (engine.enc, 0), mat: refs.crossKV, out: (engine.sub0, 0),
                    M: tailT3, N: dc.layers * 2 * DD, K: D)
        do {
            let e = encPass.begin("cross kv append")
            e.setComputePipelineState(crossKVAppendPipe)
            e.setBuffer(engine.sub0, offset: 0, index: 0)
            e.setBuffer(engine.crossKNW, offset: 0, index: 1)
            e.setBuffer(crossKV, offset: 0, index: 2)
            var p = CrossKVAppendParams(Ttail: Int32(tailT3), dst0: Int32(p3), maxT3: Int32(engine.maxT3), L: Int32(dc.layers),
                                        H: Int32(dc.heads), eps: Float(dc.eps), pad0: 0, pad1: 0)
            e.setBytes(&p, length: MemoryLayout<CrossKVAppendParams>.stride, index: 3)
            e.dispatchThreadgroups(MTLSize(width: tailT3, height: dc.layers, depth: 1),
                                   threadsPerThreadgroup: MTLSize(width: 32 * dc.heads, height: 1, depth: 1))
        }
        heads.encode(encPass, T: Tt, T3: T3t, mel: engine.melBuf, melStats: statsBuffer)
        encPass.end()
        if let blit = encCb.makeBlitCommandEncoder() {
            let tailBytes = tailT3 * D * 2
            let byteOff = p3 * D * 2
            blit.copy(from: heads.h8, sourceOffset: byteOff, to: h8, destinationOffset: byteOff, size: tailBytes)
            blit.copy(from: heads.h18, sourceOffset: byteOff, to: h18, destinationOffset: byteOff, size: tailBytes)
            blit.endEncoding()
        }
        encCb.commit()

        let priorValid = !cold && !refresh && primed && lastDecodeValid && genIds.last == engine.cfg.eos && lastReqTrim >= 0
        let previousPrefix = priorValid ? max(0, genIds.count - 1) : 0
        let keep = priorValid ? max(0, previousPrefix - StreamingSession.tokenRollback) : 0
        let resume = priorValid && keep > 0
        let P = prompt.count

        let tok = engine.tokens.contents().assumingMemoryBound(to: Int32.self)
        for (i, id) in prompt.enumerated() { tok[i] = Int32(id) }
        if resume {
            for j in 0..<keep { tok[P + j] = Int32(genIds[j]) }
        }
        let st = engine.state.contents().assumingMemoryBound(to: Int32.self)
        st[0] = Int32(resume ? P - 1 + keep : P - 1)
        st[1] = 0
        st[2] = Int32(P)
        st[3] = Int32(engine.maxLen)
        st[4] = Int32(engine.cfg.eos)

        guard let decCb = engine.gpu.queue.makeCommandBuffer() else { throw EngineError.noGPU }
        if let blit = decCb.makeBlitCommandEncoder() {
            blit.copy(from: crossKV, sourceOffset: 0, to: engine.crossKV, destinationOffset: 0, size: crossKV.length)
            if resume {
                blit.copy(from: decK, sourceOffset: 0, to: engine.cacheK, destinationOffset: 0, size: decK.length)
                blit.copy(from: decV, sourceOffset: 0, to: engine.cacheV, destinationOffset: 0, size: decV.length)
            }
            blit.endEncoding()
        }
        let decPass = try Pass(decCb)
        engine.encodeEmbedding(decPass, rows: resume ? 1 : P)
        decPass.end()
        decCb.commit()

        engine.initIndirectArgs(idle: false)
        let maxSteps = engine.maxLen - P
        var encodedSteps = 0
        var inflight: [MTLCommandBuffer] = [decCb]
        var stepBuffers: [MTLCommandBuffer] = [decCb]
        defer { for pending in inflight { pending.waitUntilCompleted() } }
        while encodedSteps < maxSteps && st[1] == 0 {
            while inflight.count >= 2 {
                let oldest = inflight.removeFirst()
                oldest.waitUntilCompleted()
                if let error = oldest.error { throw error }
            }
            if st[1] != 0 { break }
            let n = min(8, maxSteps - encodedSteps)
            guard let cbStep = engine.gpu.queue.makeCommandBuffer() else { throw EngineError.noGPU }
            let stepPass = try Pass(cbStep)
            let firstRows = encodedSteps == 0 ? (resume ? 1 : P) : 1
            engine.encodeSteps(stepPass, count: n, S: T3t, firstRows: firstRows)
            stepPass.end()
            cbStep.commit()
            inflight.append(cbStep)
            stepBuffers.append(cbStep)
            encodedSteps += n
        }
        for cbuf in inflight { cbuf.waitUntilCompleted() }
        if let error = decCb.error ?? inflight.compactMap(\.error).first { throw error }
        inflight.removeAll()
        encCb.waitUntilCompleted()
        if let error = encCb.error { throw error }
        if recomputeStats && (refresh || audio.count >= 8 * 16000) {
            memcpy(streamStats.contents(), engine.melStats.contents(), streamStats.length)
            statsFrozen = true
        }
        let count = Int(st[0]) + 2
        guard count >= P else { throw EngineError.badModel("invalid decoder position") }
        let ids = (P..<min(count, engine.maxLen)).map { Int(tok[$0]) }
        let hitCap = ids.count == maxSteps && ids.last != engine.cfg.eos
        let decodedTokens = ids.count - (resume ? keep : 0)
        if resume && decodedTokens <= 2 && previousCount < audio.count
            && Engine.peakAmplitude(audio[previousCount...]) >= Engine.silencePeakThreshold
        {
            throw StreamFallback()
        }
        let text = engine.detok.decode(ids)

        if hitCap || Engine.hasLoop(text) {
            throw StreamFallback()
        }
        let tokenTiming = language == "auto" && capNeedsTokenTiming(text)
        if tokenTiming && audio.count > 2 * 16000 {
            throw StreamFallback()
        }

        var weak = false
        var alignError: String? = nil
        var words: [Engine.Word] = []
        var alignMs = 0.0
        if !text.isEmpty {
            let alignStart = Date()
            let (timed, error) = WordTimes.align(text: text, tokenizer: tokenizer, heads: heads, T: Tt, T3: T3t,
                                                 weakAlignment: &weak)
            alignError = error
            if tokenTiming && (timed.isEmpty || timed.count > 2 || error != nil) {
                throw StreamFallback()
            }
            let frameLimit = Double((request.count / hop) * hop) / 16000.0
            let limit = max(0.0, min(duration, frameLimit))
            var previousEnd = 0.0
            for item in timed {
                let rawStart = Double(item.start * hop) / 16000.0
                let rawEnd = min(limit, Double(item.end * hop) / 16000.0)
                if rawEnd <= rawStart + 0.0001 { continue }
                let startSec = max((rawStart * 100).rounded() / 100, previousEnd)
                let endSec = min((rawEnd * 100).rounded() / 100, (limit * 100).rounded(.down) / 100)
                if endSec <= startSec { continue }
                words.append(Engine.Word(text: item.text, start: startSec, end: endSec))
                previousEnd = endSec
            }
            alignMs = Date().timeIntervalSince(alignStart) * 1000
        }

        let decodeValid = ids.last == engine.cfg.eos && !hitCap
        if decodeValid {
            guard let blitCb = engine.gpu.queue.makeCommandBuffer() else { throw EngineError.noGPU }
            if let blit = blitCb.makeBlitCommandEncoder() {
                blit.copy(from: engine.cacheK, sourceOffset: 0, to: decK, destinationOffset: 0, size: decK.length)
                blit.copy(from: engine.cacheV, sourceOffset: 0, to: decV, destinationOffset: 0, size: decV.length)
                blit.endEncoding()
            }
            blitCb.commit()
            blitCb.waitUntilCompleted()
            if let error = blitCb.error { throw error }
        }

        prefixT3 = T3t
        primed = true
        if cold || refresh {
            lastRefreshAudioCount = audio.count
        }
        self.language = language
        genIds = decodeValid ? ids : []
        lastDecodeValid = decodeValid
        lastReqTrim = trim
        lastReqLength = request.count
        lastWords = words
        lastWeak = weak
        lastText = text
        lastAlignError = alignError

        var encoderGpuMs = 0.0
        if encCb.gpuStartTime > 0 && encCb.gpuEndTime > encCb.gpuStartTime {
            encoderGpuMs = (encCb.gpuEndTime - encCb.gpuStartTime) * 1000
        }
        var decoderGpuMs = 0.0
        for cbuf in stepBuffers where cbuf.gpuStartTime > 0 && cbuf.gpuEndTime > cbuf.gpuStartTime {
            decoderGpuMs += (cbuf.gpuEndTime - cbuf.gpuStartTime) * 1000
        }
        let metrics = StreamMetrics(mode: cold ? "cold" : "warm", audioSamples: audio.count, windowSamples: request.count,
                                    trimSamples: trim, totalFrames: T3t, encodedFrames: tailT3, reusedFrames: p3,
                                    decodedTokens: decodedTokens, reusedTokens: resume ? keep : 0,
                                    wallMs: Date().timeIntervalSince(wallStart) * 1000, encoderGpuMs: encoderGpuMs,
                                    decoderGpuMs: decoderGpuMs, alignMs: alignMs)
        return StreamResult(words: words, weakAlignment: weak, metrics: metrics)
    }
}

extension Engine {
    func transcribeStreaming(key: UInt64, audio: UnsafeBufferPointer<Float>, language: String) throws -> StreamResult {
        let samples = Array(audio)
        let session: StreamingSession
        if let existing = streams[key] {
            session = existing
        } else {
            session = try StreamingSession(engine: self)
            streams[key] = session
        }
        streamOrder.removeAll { $0 == key }
        streamOrder.append(key)
        let tag = key >> 32
        for other in Array(streams.keys) where other != key && (other >> 32) == tag {
            streams.removeValue(forKey: other)
            streamOrder.removeAll { $0 == other }
        }
        while streamOrder.count > 2 {
            let oldest = streamOrder.removeFirst()
            streams.removeValue(forKey: oldest)
        }
        do {
            return try session.run(request: samples, language: language)
        } catch {
            streams.removeValue(forKey: key)
            streamOrder.removeAll { $0 == key }
            throw error
        }
    }

    func resetStreams() {
        streams.removeAll()
        streamOrder.removeAll()
    }
}
