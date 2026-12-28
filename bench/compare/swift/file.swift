import Foundation
func run() -> UInt64 {
    guard CommandLine.arguments.count > 1, let f = fopen(CommandLine.arguments[1], "rb") else { exit(1) }
    var chunk = [UInt8](repeating: 0, count: 65536)
    var sum: UInt64 = 0
    while true {
        let n = fread(&chunk, 1, chunk.count, f)
        if n == 0 { break }
        for i in 0..<n { sum += UInt64(chunk[i]) }
    }
    fclose(f)
    return sum
}
print(run())
