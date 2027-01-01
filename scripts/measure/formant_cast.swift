// Offline only. Find a three-panel voicing for three vowel peaks in Hz.
// swift scripts/measure/formant_cast.swift unit-survey.json 730 1090 2440
import Foundation
import Metal

struct Survey: Decodable {
    struct Panel: Decodable {
        struct Key: Decodable {
            let hz, h2, level, attack: Float
        }
        let keys: [Key]
        let sources: [String]
    }
    let version: Int
    let panels: [Panel]
}

func stop(_ reason: String) -> Never {
    FileHandle.standardError.write(Data((reason + "\n").utf8))
    exit(1)
}

let args = CommandLine.arguments
let peaks = args.dropFirst(2).compactMap { Float($0) }
guard args.count == 5, peaks.count == 3, peaks.allSatisfy({ (50...8000).contains($0) }),
      peaks[0] < peaks[1], peaks[1] < peaks[2] else {
    stop("Expected unit-survey.json and three ascending peaks in Hz from 50 to 8000")
}
let file = try FileHandle(forReadingFrom: URL(fileURLWithPath: args[1]))
let data = try file.read(upToCount: 262145) ?? Data()
try file.close()
guard data.count <= 262144 else { stop("Survey exceeds 256 KiB") }
let survey = try JSONDecoder().decode(Survey.self, from: data)
guard survey.version == 1, survey.panels.count == 3,
      survey.panels.allSatisfy({ $0.keys.count == 49 && $0.sources.count == 2 }),
      Set(survey.panels.flatMap { $0.sources.map { $0.lowercased() } }).count == 6
else { stop("Expected 49 paired measurements per panel and six different sources") }

// Keep only the fundamental and the second harmonic, the two levels
// measured for each key. Attack is the measured rise time in milliseconds.
var partials = [SIMD4<Float>]()
for panel in survey.panels {
    for k in panel.keys {
        guard (10...10000).contains(k.hz), (-160...0).contains(k.level),
              (-160...80).contains(k.h2), (0...5000).contains(k.attack) else { stop("Invalid key") }
        for h in [1, 2] {
            partials.append(SIMD4(1200 * log2(k.hz * Float(h)), k.level + (h == 2 ? k.h2 : 0), k.attack, k.hz * Float(h)))
        }
    }
}

let shader = """
#include <metal_stdlib>
using namespace metal;
kernel void rankVoices(device const float4 *keys [[buffer(0)]],
                       constant float4 &target [[buffer(1)]],
                       device uint2 *best [[buffer(2)]],
                       uint i [[thread_position_in_grid]],
                       uint lane [[thread_index_in_threadgroup]],
                       uint group [[threadgroup_position_in_grid]]) {
    threadgroup uint2 rank[128];
    float score = INFINITY;
    if (i < 98*98*98) {
        float4 a = keys[i/9604], b = keys[98+(i/98)%98], c = keys[196+i%98];
        float4 lo = min(a,min(b,c)), hi = max(a,max(b,c));
        float mid = max(min(a.x,b.x),min(max(a.x,b.x),c.x));
        float3 pitch = (float3(lo.x,mid,hi.x) - target.xyz)/50.0f;
        float2 spread = (hi.yz-lo.yz)/float2(12.0f,40.0f);
        score = dot(pitch,pitch) + dot(spread,spread);
    }
    // Nonnegative float bits sort in the same order as their values.
    rank[lane] = uint2(as_type<uint>(score),i);
    for (uint stride=64; stride>0; stride/=2) {
        threadgroup_barrier(mem_flags::mem_threadgroup);
        if (lane < stride && rank[lane+stride].x < rank[lane].x)
            rank[lane] = rank[lane+stride];
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (lane == 0) best[group] = rank[0];
}
"""
guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else {
    stop("No Metal device")
}
let library = try device.makeLibrary(source: shader, options: nil)
guard let function = library.makeFunction(name: "rankVoices") else { stop("Missing kernel") }
let pipeline = try device.makeComputePipelineState(function: function)
let count = 98*98*98
let groups = (count+127)/128
typealias Rank = SIMD2<UInt32>
guard pipeline.maxTotalThreadsPerThreadgroup >= 128,
      let input = device.makeBuffer(bytes: partials, length: partials.count * MemoryLayout<SIMD4<Float>>.stride, options: .storageModeShared),
      let result = device.makeBuffer(length: groups * MemoryLayout<Rank>.stride, options: .storageModeShared),
      let command = queue.makeCommandBuffer(), let encoder = command.makeComputeCommandEncoder() else { stop("Metal setup failed") }
var target = SIMD4<Float>(1200*log2(peaks[0]),1200*log2(peaks[1]),1200*log2(peaks[2]),0)
encoder.setComputePipelineState(pipeline)
encoder.setBuffer(input, offset: 0, index: 0)
encoder.setBytes(&target, length: MemoryLayout.size(ofValue: target), index: 1)
encoder.setBuffer(result, offset: 0, index: 2)
encoder.dispatchThreadgroups(MTLSize(width:groups,height:1,depth:1), threadsPerThreadgroup: MTLSize(width:128,height:1,depth:1))
encoder.endEncoding()
command.commit()
command.waitUntilCompleted()
guard command.status == .completed else { stop(command.error?.localizedDescription ?? "Metal failed") }
let winners = UnsafeBufferPointer(start: result.contents().bindMemory(to: Rank.self, capacity: groups), count: groups)
guard let best = winners.min(by: { $0.x < $1.x }), best.y < count else { stop("No match") }
let index = Int(best.y)
let notes = [index/9604,(index/98)%98,index%98]
print(device.name, count, "candidates, GPU ms", (command.gpuEndTime-command.gpuStartTime)*1000)
print("Score", Float(bitPattern:best.x), "candidate", index)
for (panel, n) in notes.enumerated() {
    let p = partials[panel*98+n]
    print(["LEFT","CENTER","RIGHT"][panel], "MIDI",48+n/2,"harmonic",1+n%2,"Hz",p.w,"estimated dBFS",p.y,"rise ms",p.z)
}
