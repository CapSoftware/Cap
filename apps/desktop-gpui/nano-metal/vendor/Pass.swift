import Metal

final class Pass {
    let encoder: MTLComputeCommandEncoder

    init(_ cb: MTLCommandBuffer) throws {
        encoder = try capRequire(cb.makeComputeCommandEncoder())
    }

    func begin(_ category: String) -> MTLComputeCommandEncoder { encoder }

    func end() { encoder.endEncoding() }
}
