// Separate launchd service. Only pmset's disablesleep flag is ever changed.
// A client keeps a bounded session alive with single-byte heartbeats.
import Darwin
import Foundation
import IOKit.ps

enum ResultCode: UInt8 {
    case running = 1, off, expired, battery, unplugged, hot, unavailable, occupied, failed, restoreFailed, disconnected
}

struct Reading {
    let percent: Int?
    let ac: Bool?
    let thermal: ProcessInfo.ThermalState
    let degrees: Double?

    func refusal(allowBattery: Bool, floor: UInt8, ceiling: UInt8) -> ResultCode? {
        guard let percent, (0...100).contains(percent), let ac, let degrees,
              degrees.isFinite, degrees > 0 else { return .unavailable }
        guard thermal == .nominal || thermal == .fair, degrees < Double(ceiling) else { return .hot }
        guard percent > Int(floor) else { return .battery }
        guard ac || allowBattery else { return .unplugged }
        return nil
    }
}

func reading() -> Reading {
    let power = batterySnapshot()
    let ac: Bool? = switch power.source {
    case "AC Power": true
    case "Battery Power": false
    default: nil
    }
    return Reading(percent: power.percent, ac: ac, thermal: ProcessInfo.processInfo.thermalState,
                   degrees: temperatures().map(\.celsius).max())
}

// The marker lives on persistent, root-only storage. If the service dies
// between marking and clearing it, launchd restarts it in recovery mode.
struct SleepSetting {
    let marker: String
    let read: () -> Bool?
    let write: (Bool) -> Bool

    func restore() -> Bool {
        guard FileManager.default.fileExists(atPath: marker) else { return true }
        if read() != false { guard write(false), read() == false else { return false } }
        return unlink(marker) == 0
    }

    func start() -> ResultCode {
        guard let disabled = read() else { return .failed }
        guard !disabled else { return .occupied }
        let fd = open(marker, O_CREAT | O_EXCL | O_WRONLY | O_NOFOLLOW, 0o600)
        guard fd >= 0 else { return .failed }
        let saved = fsync(fd) == 0
        close(fd)
        guard saved, write(true), read() == true else {
            return restore() ? .failed : .restoreFailed
        }
        return .running
    }
}

func pmset(_ args: [String]) -> String? {
    let p = Process()
    p.executableURL = URL(fileURLWithPath: "/usr/bin/pmset")
    p.arguments = args
    p.environment = ["LC_ALL":"C"]
    let pipe = Pipe()
    p.standardOutput = pipe
    p.standardError = FileHandle.nullDevice
    do { try p.run() } catch { return nil }
    let data = pipe.fileHandleForReading.readDataToEndOfFile()
    p.waitUntilExit()
    return p.terminationStatus == 0 ? String(data: data, encoding: .utf8) : nil
}

func disabled() -> Bool? {
    guard let output = pmset(["-g"]) else { return nil }
    for line in output.split(separator: "\n") {
        let fields = line.split(whereSeparator: { $0.isWhitespace })
        if fields.count == 2 && fields[0] == "SleepDisabled" {
            return fields[1] == "0" ? false : fields[1] == "1" ? true : nil
        }
    }
    return nil
}

func sendCode(_ fd: Int32, _ code: ResultCode) -> Bool {
    var b = code.rawValue
    return write(fd, &b, 1) == 1
}

func receive(_ fd: Int32, _ ms: Int32) -> UInt8? {
    var event = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
    var byte: UInt8 = 0
    guard poll(&event, 1, ms) == 1, event.revents == POLLIN, read(fd, &byte, 1) == 1 else { return nil }
    return byte
}

func session(_ fd: Int32, setting: SleepSetting, sample: () -> Reading = reading,
             clock: () -> ContinuousClock.Instant = { .now }, heartbeat: Int32 = 6500) -> ResultCode {
    // Version 2 cannot be mistaken for a valid duration by a legacy helper.
    guard receive(fd, 2000) == 2, let request = receive(fd, 500),
          let floor = receive(fd, 500), (10...95).contains(floor),
          let ceiling = receive(fd, 500), (60...70).contains(ceiling) else { return .failed }
    // The high bit allows battery use. Keep legacy minute values and
    // reserve 3 and 4 for whole hours beyond the seven-bit minute range.
    let battery = request & 128 != 0
    let minutes: Int
    switch request & 127 {
    case 15, 30, 60, 120: minutes = Int(request & 127)
    case 3: minutes = 180
    case 4 where !battery: minutes = 240
    default: return .failed
    }
    if let reason = sample().refusal(allowBattery: battery, floor: floor, ceiling: ceiling) { return reason }
    let deadline = clock() + .seconds(minutes * 60)
    let start = setting.start()
    guard start == .running else { return start }
    var reason = ResultCode.disconnected
    while !stopping {
        // A timeout, EOF or unexpected command releases the lease.
        let remaining = clock().duration(to: deadline)
        if remaining <= .zero { reason = .expired; break }
        if let stop = sample().refusal(allowBattery: battery, floor: floor, ceiling: ceiling) { reason = stop; break }
        guard setting.read() == true else { reason = .failed; break }
        guard sendCode(fd, .running) else { break }
        let wait = min(heartbeat, Int32(remaining / .milliseconds(1)))
        guard let command = receive(fd, wait) else {
            if clock() >= deadline { reason = .expired }
            break
        }
        if command == 0 { reason = .off; break }
        if command != 1 { break }
    }
    return setting.restore() ? reason : .restoreFailed
}

nonisolated(unsafe) var stopping = false

#if !LID_TEST
@main
struct LidService {
    static func main() {
        if CommandLine.arguments.count == 2, CommandLine.arguments[1] == "check" {
            let r = reading()
            print("Battery",r.percent as Any,"AC",r.ac as Any,"thermal",r.thermal.rawValue,
                  "die",r.degrees as Any,"SleepDisabled",disabled() as Any)
            return
        }
        guard geteuid() == 0, CommandLine.arguments.count == 2,
              let uid = uid_t(CommandLine.arguments[1]), uid > 0 else { exit(1) }
        signal(SIGPIPE, SIG_IGN)
        signal(SIGTERM) { _ in stopping = true }
        signal(SIGINT) { _ in stopping = true }
        let setting = SleepSetting(marker: "/var/db/orbit-lid.active", read: disabled,
                                   write: { pmset(["-a", "disablesleep", $0 ? "1" : "0"]) != nil })
        // A stalled sensor or pmset must not leave a lease active indefinitely.
        alarm(20)
        guard setting.restore() else { exit(1) }
        let path = "/var/run/orbit-lid.sock"
        let server = socket(AF_UNIX, SOCK_STREAM, 0)
        guard server >= 0 else { exit(1) }
        _ = fcntl(server, F_SETFD, FD_CLOEXEC)
        defer { close(server); unlink(path) }
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        addr.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
        withUnsafeMutableBytes(of: &addr.sun_path) { $0.copyBytes(from: path.utf8) }
        unlink(path)
        umask(0o077)
        let result = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(server, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard result == 0, chmod(path, 0o600) == 0, chown(path, uid, gid_t.max) == 0,
              listen(server, 1) == 0 else { exit(1) }
        alarm(0)
        while !stopping {
            var event = pollfd(fd: server, events: Int16(POLLIN), revents: 0)
            guard poll(&event, 1, 1000) == 1 else { continue }
            let client = accept(server, nil, nil)
            guard client >= 0 else { continue }
            defer { close(client) }
            _ = fcntl(client, F_SETFD, FD_CLOEXEC)
            var peer: uid_t = 0, group: gid_t = 0
            guard getpeereid(client, &peer, &group) == 0, peer == uid else { continue }
            alarm(20)
            let reason = session(client, setting: setting, sample: { alarm(20); return reading() })
            _ = sendCode(client, reason)
            if reason == .restoreFailed { exit(1) }
            alarm(0)
        }
    }
}
#endif
