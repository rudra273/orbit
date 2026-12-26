import Darwin
import Foundation
import IOKit.ps
import CoreGraphics

struct CompanionError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

struct Sample: Encodable {
    let host: String
    let cpu: Double
    let thermal: String
    let power: PowerSnapshot
    let hottestDie: Temperature?
    let processes: [ProcessUsage]?
}

struct PowerSnapshot: Encodable {
    let percent: Int?
    let charging: Bool?
    let source: String?
    let closed: Bool?
    let externalDisplay: Bool?
}

func lidClosed() -> Bool? {
    let root = IOServiceGetMatchingService(kIOMainPortDefault, IOServiceMatching("IOPMrootDomain"))
    guard root != 0 else { return nil }
    defer { IOObjectRelease(root) }
    return IORegistryEntryCreateCFProperty(root, "AppleClamshellState" as CFString,
                                            kCFAllocatorDefault, 0)?.takeRetainedValue() as? Bool
}

func externalDisplayConnected() -> Bool? {
    var ids = [CGDirectDisplayID](repeating: 0, count: 16)
    var count: UInt32 = 0
    guard CGGetOnlineDisplayList(16, &ids, &count) == .success, count > 0 else { return nil }
    return ids.prefix(Int(count)).contains { CGDisplayIsBuiltin($0) == 0 }
}

func powerSnapshot() -> PowerSnapshot {
    let (percent, charging, source) = batterySnapshot()
    return PowerSnapshot(percent: percent, charging: charging, source: source,
                         closed: lidClosed(), externalDisplay: externalDisplayConnected())
}

// Match the process start time as well as its PID, since macOS reuses PIDs.
func processInfo(_ pid: pid_t) -> proc_bsdinfo? {
    var info = proc_bsdinfo()
    let size = Int32(MemoryLayout<proc_bsdinfo>.size)
    guard proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, size) == size else { return nil }
    return info
}

func stopIdentity(_ pid: pid_t) -> String? {
    let user = getuid()
    guard pid > 1, user != 0, let info = processInfo(pid),
          info.pbi_uid == user, info.pbi_ruid == user else { return nil }
    var ancestor = getpid()
    while ancestor > 1 {
        guard ancestor != pid, let parent = processInfo(ancestor) else { return nil }
        ancestor = pid_t(parent.pbi_ppid)
    }
    var path = [CChar](repeating: 0, count: 4096)
    guard proc_pidpath(pid, &path, UInt32(path.count)) > 0 else { return nil }
    let executable = String(cString: path)
    let name = (executable as NSString).lastPathComponent
    guard !executable.hasPrefix("/System/"), !executable.hasPrefix("/usr/libexec/"),
          !executable.hasPrefix("/usr/sbin/"), !executable.hasPrefix("/sbin/"),
          !["orbit-server", "orbit-mac", "caffeinate", "Tailscale", "tailscale", "tailscaled"].contains(name)
    else { return nil }
    return "\(info.pbi_start_tvsec).\(info.pbi_start_tvusec):\(executable)"
}

struct ProcessUsage: Encodable {
    let pid: pid_t
    let identity: String?
    let name: String
    let cpu: Double
}

// -c requests executable names only, keeping arguments out of telemetry.
func busiestProcesses() -> [ProcessUsage]? {
    let ps = Process()
    ps.executableURL = URL(fileURLWithPath: "/bin/ps")
    ps.arguments = ["-Acr", "-o", "pid=,pcpu=,comm="]
    ps.environment = ["LC_ALL": "C"]
    let pipe = Pipe()
    ps.standardOutput = pipe
    ps.standardError = FileHandle.nullDevice
    do { try ps.run() } catch { return nil }
    let output = pipe.fileHandleForReading.readDataToEndOfFile()
    ps.waitUntilExit()
    guard ps.terminationStatus == 0 else { return nil }
    return String(decoding: output, as: UTF8.self).split(separator: "\n").prefix(5).compactMap { line in
        let fields = line.split(maxSplits: 2, whereSeparator: { $0.isWhitespace })
        guard fields.count == 3, let pid = pid_t(fields[0]), let cpu = Double(fields[1]) else { return nil }
        let name = (String(fields[2]).trimmingCharacters(in: .whitespaces) as NSString).lastPathComponent
        return ProcessUsage(pid: pid, identity: stopIdentity(pid), name: name, cpu: cpu)
    }
}

// host_statistics returns cumulative scheduler ticks for the whole machine.
func ticks() throws -> [UInt32] {
    var cpu = host_cpu_load_info()
    var count = mach_msg_type_number_t(MemoryLayout.size(ofValue: cpu) / MemoryLayout<integer_t>.size)
    let host = mach_host_self()
    defer { mach_port_deallocate(mach_task_self_, host) }
    let status = withUnsafeMutablePointer(to: &cpu) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
            host_statistics(host, HOST_CPU_LOAD_INFO, $0, &count)
        }
    }
    guard status == KERN_SUCCESS else { throw CompanionError(message: "Could not read CPU counters") }
    let t = cpu.cpu_ticks
    return [t.0, t.1, t.2, t.3]
}

func sample(includeProcesses: Bool = true) async throws -> Sample {
    let before = try ticks()
    try await Task.sleep(nanoseconds: 1_000_000_000)
    let delta = zip(try ticks(), before).map { Double($0 &- $1) }
    let total = delta.reduce(0, +)
    guard total > 0 else { throw CompanionError(message: "No CPU ticks sampled") }
    let heat: String
    switch ProcessInfo.processInfo.thermalState {
    case .nominal: heat = "Nominal"
    case .fair: heat = "Fair"
    case .serious: heat = "Serious"
    case .critical: heat = "Critical"
    @unknown default: heat = "Unknown"
    }
    return Sample(host: ProcessInfo.processInfo.hostName, cpu: 100 * (1 - delta[Int(CPU_STATE_IDLE)] / total), thermal: heat, power: powerSnapshot(),
                  hottestDie: temperatures().max { $0.celsius < $1.celsius }, processes: includeProcesses ? busiestProcesses() : nil)
}

final class NoRedirect: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

struct Connection {
    let origin: URL
    let token: String
    let session = URLSession(configuration: .ephemeral, delegate: NoRedirect(), delegateQueue: nil)

    init() throws {
        let config = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".config/orbit")
        let address = try String(contentsOf: config.appendingPathComponent("mac-url"), encoding: .utf8)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: address), let host = url.host, url.user == nil, url.password == nil,
              url.scheme == "https" || (url.scheme == "http" && ["127.0.0.1", "localhost", "[::1]"].contains(host))
        else { throw CompanionError(message: "Use an HTTPS Orbit URL or loopback HTTP in mac-url") }
        origin = url
        token = try String(contentsOf: config.appendingPathComponent("mac-token"), encoding: .utf8)
            .trimmingCharacters(in: .whitespacesAndNewlines)
    }

    func post(_ path: String, _ body: Data, timeout: TimeInterval) async throws -> Data {
        var request = URLRequest(url: origin.appendingPathComponent(path))
        request.httpMethod = "POST"
        request.httpBody = body
        request.timeoutInterval = timeout
        request.setValue("Bearer " + token, forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        let (data, response) = try await session.data(for: request)
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(status) else { throw CompanionError(message: "Orbit returned HTTP \(status)") }
        return data
    }
}

@main
struct Companion {
    static func main() async {
        let args = Array(CommandLine.arguments.dropFirst())
        do {
            if args == ["inventory"] { FileHandle.standardOutput.write(try await inventory()); return }
            if args.count == 2, args[0] == "birth", let pid = Int32(args[1]), let info = processInfo(pid) { print(birth(info)); return }
            if args.count == 2, args[0] == "identity", let pid = pid_t(args[1]) {
                guard let identity = stopIdentity(pid) else {
                    throw CompanionError(message: "Process unavailable or protected")
                }
                print(identity)
                return
            }
            if args.isEmpty || args == ["sample"] {
                print(String(decoding: try await JSONEncoder().encode(sample()), as: UTF8.self))
                return
            }
            if args.count == 3, args[0] == "stop", let pid = pid_t(args[1]) {
                guard stopIdentity(pid) == args[2] else {
                    throw CompanionError(message: "Process changed or is protected")
                }
                guard kill(pid, SIGTERM) == 0 else {
                    throw CompanionError(message: "Could not request termination")
                }
                return
            }
            let orbit = try Connection()
            if args == ["permission"] {
                let body = FileHandle.standardInput.readDataToEndOfFile()
                let data = try await orbit.post("companion/permission", body, timeout: 98)
                printDecision(data == Data("allow".utf8))
                return
            }
            throw CompanionError(message: "Usage: orbit-mac [sample|permission]")
        } catch {
            log(error)
            if args == ["permission"] { printDecision(false) } else { exit(1) }
        }
    }

    static func printDecision(_ allow: Bool) {
        let behavior = allow ? "allow" : "deny"
        print(#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"\#(behavior)"}}}"#)
    }

    static func log(_ error: Error) {
        FileHandle.standardError.write(Data(("orbit-mac: " + error.localizedDescription + "\n").utf8))
    }
}
