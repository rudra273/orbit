import Foundation
import Darwin

@main
struct LidTests {
    static func main() throws {
        signal(SIGPIPE, SIG_IGN)
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: dir) }
        let marker = dir.appendingPathComponent("active").path
        var disabled = false
        var changes = [Bool]()
        var failRestore = false
        let setting = SleepSetting(marker: marker, read: { disabled }, write: {
            if !$0 && failRestore { return false }
            changes.append($0)
            disabled = $0
            return true
        })
        let cool = Reading(percent: 70, ac: true, thermal: .nominal, degrees: 42)
        let low = Reading(percent: 20, ac: false, thermal: .nominal, degrees: 42)
        let battery = Reading(percent: 65, ac: false, thermal: .nominal, degrees: 42)
        let hot = Reading(percent: 70, ac: true, thermal: .serious, degrees: 45)
        let high = Reading(percent: 70, ac: true, thermal: .nominal, degrees: 65)
        let unknown = Reading(percent: 70, ac: true, thermal: .nominal, degrees: nil)

        func run(_ commands: [UInt8], _ snapshot: [Reading], advance: Int = 0, floor: UInt8 = 20, ceiling: UInt8 = 65, version: UInt8 = 2) -> ResultCode {
            var sockets = [Int32](repeating: 0, count: 2)
            precondition(socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets) == 0)
            defer { close(sockets[0]); close(sockets[1]) }
            for b in [version, commands[0], floor, ceiling] + commands.dropFirst() {
                var byte = b
                precondition(write(sockets[0], &byte, 1) == 1)
            }
            var values = snapshot
            var now = ContinuousClock.now
            let result = session(sockets[1], setting: setting, sample: {
                values.count > 1 ? values.removeFirst() : values[0]
            }, clock: {
                defer { now += .seconds(advance) }
                return now
            }, heartbeat: 5)
            if result != .restoreFailed && result != .occupied {
                precondition(!disabled && !FileManager.default.fileExists(atPath: marker))
            }
            return result
        }
        precondition(run([0],[cool]) == .failed)
        precondition(run([15],[battery]) == .unplugged)
        precondition(run([30],[low]) == .battery)
        precondition(run([60],[hot]) == .hot)
        precondition(run([15],[unknown]) == .unavailable)
        precondition(run([143],[battery],floor: 9) == .failed)
        precondition(run([143],[battery],floor: 96) == .failed)
        precondition(run([143],[battery],ceiling: 59) == .failed)
        precondition(run([143],[battery],ceiling: 71) == .failed)
        precondition(run([143],[battery],version: 15) == .failed)
        precondition(run([143],[battery],floor: 65) == .battery)
        precondition(run([143],[high],ceiling: 60) == .hot)
        precondition(run([128+4],[battery]) == .failed)
        precondition(run([128+4],[cool]) == .failed)
        precondition(run([4],[battery]) == .unplugged)
        precondition(run([5],[cool]) == .failed)
        precondition(changes.isEmpty)
        precondition(run([15,1,0],[cool]) == .off && changes == [true,false])
        // Advance the monotonic clock to either side of the actual deadline.
        for (command, seconds) in [(UInt8(128+120),7200),(128+3,10800),(3,10800),(4,14400)] {
            let source = command & 128 == 0 ? cool : battery
            precondition(run([command,0],[source],advance:seconds-1) == .off)
            precondition(run([command],[source],advance:seconds) == .expired)
        }
        precondition(run([4,1],[cool,cool,battery]) == .unplugged)
        precondition(run([128+3,1],[battery,battery,low]) == .battery)
        precondition(run([4,1],[cool,cool,high]) == .hot)
        precondition(run([128+15,0],[battery]) == .off)
        precondition(run([143,1],[battery,battery,low]) == .battery)
        precondition(run([143,0],[low],floor: 10) == .off)
        precondition(run([143,0],[high],ceiling: 70) == .off)
        precondition(run([143,1],[battery,battery,high]) == .hot)
        precondition(run([15,1],[cool,cool,battery]) == .unplugged)
        precondition(run([15,1],[cool,cool,high]) == .hot)
        precondition(run([15,1],[cool,cool,hot]) == .hot)
        precondition(run([15,1],[cool,cool,unknown]) == .unavailable)
        precondition(run([15],[cool],advance:901) == .expired)
        precondition(run([15],[cool]) == .disconnected)
        disabled = true
        precondition(run([15],[cool]) == .occupied && disabled)
        disabled = false
        failRestore = true
        precondition(run([15,0],[cool]) == .restoreFailed && disabled)
        failRestore = false
        precondition(setting.restore() && !disabled)
        precondition(setting.start() == .running && disabled)
        precondition(setting.restore() && !disabled)
        print("Closed-lid tests passed (simulated sleep setting)")
    }
}
