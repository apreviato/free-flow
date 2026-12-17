import Foundation

/// Runs one short brain command (`freeflow notes ...`) and returns its stdout.
public struct BrainCommand {
    public var executable: String
    public var prefix: [String]  // interpreter flags or `uv run ... python`
    public var environment: [String: String]

    /// From BrainLaunch's interpreter search: `-I` keeps the user's Python setup out.
    public init(command: BrainLaunch.Command, environment: [String: String] = ProcessInfo.processInfo.environment) {
        let python = command.arguments.prefix { $0 != "-m" }
        var flags = Array(python)
        if !flags.contains("-I") && command.arguments.first != "run" { flags.insert("-I", at: 0) }
        self.executable = command.executable
        self.prefix = flags
        self.environment = environment
    }

    /// Stdout, or nil when the command cannot start or outlives `timeout` (it is then stopped).
    public func run(_ arguments: [String], timeout: TimeInterval) -> Data? {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: executable)
        p.arguments = prefix + arguments
        var env = environment
        env["PYTHONUNBUFFERED"] = "1"
        p.environment = env
        let out = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        p.standardInput = FileHandle.nullDevice
        var collected = Data()
        let lock = NSLock()
        out.fileHandleForReading.readabilityHandler = { h in
            let d = h.availableData
            lock.lock(); collected.append(d); lock.unlock()
        }
        do { try p.run() } catch { return nil }
        let deadline = Date().addingTimeInterval(timeout)
        while p.isRunning && Date() < deadline { Thread.sleep(forTimeInterval: 0.05) }
        if p.isRunning { p.terminate(); p.waitUntilExit(); return nil }
        p.waitUntilExit()
        out.fileHandleForReading.readabilityHandler = nil
        let rest = out.fileHandleForReading.readDataToEndOfFile()
        lock.lock(); defer { lock.unlock() }
        return collected + rest
    }
}
