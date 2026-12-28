// The size comes from the command line, so it cannot be computed at compile time.
func size(_ d: Int) -> Int { CommandLine.arguments.count > 1 ? Int(CommandLine.arguments[1]) ?? d : d }
final class Node { let left: Node?; let right: Node?; init(_ l: Node?, _ r: Node?) { left = l; right = r } }
func make(_ d: Int) -> Node? { d == 0 ? nil : Node(make(d - 1), make(d - 1)) }
func count(_ t: Node?) -> Int { guard let n = t else { return 1 }; return count(n.left) + count(n.right) }
let d = size(15)
var a = 0
for _ in 0..<50 { a += count(make(d)) }
print(a)
