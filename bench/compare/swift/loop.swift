// The size comes from the command line, so it cannot be computed at compile time.
func size(_ d: Int) -> Int { CommandLine.arguments.count > 1 ? Int(CommandLine.arguments[1]) ?? d : d }
func run(_ n: Int) -> Int { var i = 0, a = 0; while i != n { a += i % 7; i += 1 }; return a }
print(run(size(10_000_000)))
