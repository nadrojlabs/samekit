import Foundation

enum EngineError: LocalizedError {
    case binaryNotFound
    case commandFailed(code: Int32, stderr: String)
    case invalidOutput(String)

    var errorDescription: String? {
        switch self {
        case .binaryNotFound:
            return "Could not find the `samekit` binary. Build or install `samekit` first."
        case .commandFailed(_, let stderr):
            return stderr.isEmpty ? "SameKit command failed." : stderr
        case .invalidOutput(let msg):
            return "Unexpected output from SameKit: \(msg)"
        }
    }
}

final class EngineBridge: @unchecked Sendable {
    private var watchProcess: Process?
    private let watchLock = NSLock()

    func resolveBinaryPath() -> String? {
        if let envBin = ProcessInfo.processInfo.environment["SAMEKIT_BIN"],
           FileManager.default.isExecutableFile(atPath: envBin) {
            return envBin
        }

        if let bundled = Bundle.main.resourceURL?.appendingPathComponent("samekit").path,
           FileManager.default.isExecutableFile(atPath: bundled) {
            return bundled
        }

        let candidates = [
            "/opt/homebrew/bin/samekit",
            "/usr/local/bin/samekit",
            "\(NSHomeDirectory())/.local/bin/samekit",
            "\(NSHomeDirectory())/.cargo/bin/samekit",
            "/tmp/samekit-target/release/samekit",
            "/tmp/samekit-target/debug/samekit"
        ]
        for path in candidates where FileManager.default.isExecutableFile(atPath: path) {
            return path
        }
        return nil
    }

    func runJSON<T: Decodable>(_ args: [String], stdin: String? = nil, cwd: String? = nil) async throws -> T {
        let data = try await runRaw(args + ["--json"], stdin: stdin, cwd: cwd)
        do {
            return try JSONDecoder().decode(T.self, from: data)
        } catch {
            let preview = String(data: data, encoding: .utf8) ?? "<binary>"
            throw EngineError.invalidOutput("\(error.localizedDescription)\n\(preview)")
        }
    }

    @discardableResult
    func runRaw(_ args: [String], stdin: String? = nil, cwd: String? = nil) async throws -> Data {
        guard let bin = resolveBinaryPath() else {
            throw EngineError.binaryNotFound
        }

        return try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                let proc = Process()
                proc.executableURL = URL(fileURLWithPath: bin)
                proc.arguments = args
                proc.environment = Self.enrichedEnvironment()
                if let cwd {
                    proc.currentDirectoryURL = URL(fileURLWithPath: cwd)
                }

                let stdoutPipe = Pipe()
                let stderrPipe = Pipe()
                proc.standardOutput = stdoutPipe
                proc.standardError = stderrPipe

                if let stdin {
                    let stdinPipe = Pipe()
                    proc.standardInput = stdinPipe
                    if let inputData = stdin.data(using: .utf8) {
                        stdinPipe.fileHandleForWriting.write(inputData)
                    }
                    try? stdinPipe.fileHandleForWriting.close()
                }

                do {
                    try proc.run()
                    let outData = stdoutPipe.fileHandleForReading.readDataToEndOfFile()
                    let errData = stderrPipe.fileHandleForReading.readDataToEndOfFile()
                    proc.waitUntilExit()

                    if proc.terminationStatus == 0 {
                        continuation.resume(returning: outData)
                    } else {
                        let errMsg = String(data: errData, encoding: .utf8)?
                            .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                        continuation.resume(throwing: EngineError.commandFailed(
                            code: proc.terminationStatus,
                            stderr: errMsg
                        ))
                    }
                } catch {
                    continuation.resume(throwing: error)
                }
            }
        }
    }

    func startWatcher(intervalSecs: Int = 60, onEvent: @escaping @Sendable () -> Void) {
        stopWatcher()
        guard let bin = resolveBinaryPath() else { return }

        watchLock.lock()
        defer { watchLock.unlock() }

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = ["watch", "--interval-secs", "\(intervalSecs)", "--json"]
        proc.environment = Self.enrichedEnvironment()

        let stdoutPipe = Pipe()
        proc.standardOutput = stdoutPipe
        proc.standardError = Pipe()

        stdoutPipe.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            guard !data.isEmpty else { return }
            onEvent()
        }

        do {
            try proc.run()
            self.watchProcess = proc
        } catch {
            stdoutPipe.fileHandleForReading.readabilityHandler = nil
        }
    }

    func stopWatcher() {
        watchLock.lock()
        defer { watchLock.unlock() }
        if let proc = watchProcess {
            if let pipe = proc.standardOutput as? Pipe {
                pipe.fileHandleForReading.readabilityHandler = nil
            }
            if proc.isRunning {
                proc.terminate()
            }
            watchProcess = nil
        }
    }

    private static func enrichedEnvironment() -> [String: String] {
        var env = ProcessInfo.processInfo.environment
        let extra = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
        if let current = env["PATH"], !current.isEmpty {
            env["PATH"] = "\(current):\(extra)"
        } else {
            env["PATH"] = extra
        }
        return env
    }
}
