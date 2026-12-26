import Darwin
import Foundation

private func counter<T>(_ key: String, _ initial: T) -> T? {
    var value = initial
    var size = MemoryLayout<T>.size
    return withUnsafeMutableBytes(of: &value) { bytes in
        sysctlbyname(key, bytes.baseAddress, &size, nil, 0) == 0 && size == bytes.count
    } ? value : nil
}

private func vmStats() -> vm_statistics64? {
    var stats = vm_statistics64()
    var count = mach_msg_type_number_t(MemoryLayout.size(ofValue: stats) / 4)
    let host = mach_host_self()
    defer { mach_port_deallocate(mach_task_self_, host) }
    let result = withUnsafeMutablePointer(to: &stats) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
            host_statistics64(host, HOST_VM_INFO64, $0, &count)
        }
    }
    return result == KERN_SUCCESS ? stats : nil
}

func birth(_ info: proc_bsdinfo) -> String {
    "\(info.pbi_start_tvsec).\(info.pbi_start_tvusec)"
}

private struct Job: Encodable {
    let pid, parent, group: Int32
    let start, tty, name: String
    let identity: String?
    let rss: UInt64
    let cpu: Double?
    let ports: [Int]
    let cwd: String?
}

private struct Inventory: Encodable {
    let total: UInt64
    let pressure: Int32?
    let compressed, used, swap: UInt64?
    let cpu: Double
    let thermal: String
    let temperature: Double?
    let jobs: [Job]
    let truncated: Bool
    let portsAvailable: Bool
}

// LISTEN sockets only. Discard addresses and never request command arguments.
private func listeners() -> [Int32:[Int]]? {
    let command = Process(), pipe = Pipe()
    command.executableURL = URL(fileURLWithPath: "/usr/sbin/lsof")
    command.arguments = ["-nP", "-a", "-u", String(getuid()), "-iTCP", "-sTCP:LISTEN", "-Fpn"]
    command.standardOutput = pipe
    command.standardError = FileHandle.nullDevice
    do { try command.run() } catch { return nil }
    let data = pipe.fileHandleForReading.readDataToEndOfFile()
    command.waitUntilExit()
    guard command.terminationStatus == 0 else { return nil }
    var result = [Int32:[Int]](), pid: Int32?
    for line in String(decoding:data, as:UTF8.self).split(separator:"\n") {
        if line.first == "p" { pid = Int32(line.dropFirst()) }
        if line.first == "n", let id = pid, let tail = line.split(separator:":").last,
           let port = Int(tail), !(result[id] ?? []).contains(port) { result[id,default:[]].append(port) }
    }
    return result
}

private func tasks() throws -> [Int32:proc_taskallinfo] {
    var ids = [Int32](repeating:0,count:16384)
    let n = ids.withUnsafeMutableBytes { proc_listallpids($0.baseAddress, Int32($0.count)) }
    guard n > 0 else { throw CompanionError(message:"Cannot enumerate processes") }
    var result = [Int32:proc_taskallinfo]()
    for pid in ids.prefix(Int(n)) where pid > 1 && pid != getpid() {
        var t = proc_taskallinfo()
        let size = Int32(MemoryLayout.size(ofValue:t))
        if proc_pidinfo(pid, PROC_PIDTASKALLINFO, 0, &t, size) == size,
           t.pbsd.pbi_uid == getuid(), t.pbsd.pbi_ruid == getuid() { result[pid] = t }
    }
    return result
}

private func folder(_ pid: Int32) -> String? {
    var info = proc_vnodepathinfo()
    let size = Int32(MemoryLayout.size(ofValue:info))
    guard proc_pidinfo(pid, PROC_PIDVNODEPATHINFO, 0, &info, size) == size else { return nil }
    return withUnsafeBytes(of:info.pvi_cdir.vip_path) { String(decoding:$0.prefix { $0 != 0 },as:UTF8.self) }
}

func inventory() async throws -> Data {
    let first = try tasks(), time = DispatchTime.now().uptimeNanoseconds
    let host = try await sample(includeProcesses:false)
    let last = try tasks()
    let interval = Double(DispatchTime.now().uptimeNanoseconds - time)
    let ports = listeners()
    var jobs = [Job]()
    for (pid,t) in last.sorted(by: { $0.key < $1.key }).prefix(4096) {
        let b = t.pbsd, start = birth(b)
        var cpu: Double?
        if let old = first[pid], birth(old.pbsd) == start {
            let diff = Double(t.ptinfo.pti_total_user + t.ptinfo.pti_total_system)
                - Double(old.ptinfo.pti_total_user + old.ptinfo.pti_total_system)
            cpu = max(0,100 * diff / interval)
        }
        let name = withUnsafeBytes(of:b.pbi_name) { String(decoding:$0.prefix { $0 != 0 },as:UTF8.self) }
        let short = withUnsafeBytes(of:b.pbi_comm) { String(decoding:$0.prefix { $0 != 0 },as:UTF8.self) }
        let tty = b.e_tdev == UInt32.max ? nil : devname(dev_t(bitPattern:b.e_tdev), S_IFCHR)
        let identity = stopIdentity(pid), cwd = folder(pid)
        guard let current = processInfo(pid), birth(current) == start else { continue }
        jobs.append(Job(pid:pid,parent:Int32(b.pbi_ppid),group:Int32(b.pbi_pgid),start:start,
                        tty:tty.map { String(cString:$0) } ?? "Detached",name:name.isEmpty ? short : name,
                        identity:identity,rss:t.ptinfo.pti_resident_size,cpu:cpu,ports:ports?[pid] ?? [],cwd:cwd))
    }
    let vm = vmStats(), page = UInt64(getpagesize())
    let pressure = counter("kern.memorystatus_vm_pressure_level",Int32(0))
    let swap = counter("vm.swapusage",xsw_usage())?.xsu_used
    return try JSONEncoder().encode(Inventory(total:ProcessInfo.processInfo.physicalMemory,
        pressure:pressure, compressed:vm.map { UInt64($0.compressor_page_count)*page },
        used:vm.map { (UInt64($0.internal_page_count) + UInt64($0.wire_count) + UInt64($0.compressor_page_count)
            - min(UInt64($0.internal_page_count),UInt64($0.purgeable_count))) * page },
        swap:swap,cpu:host.cpu,thermal:host.thermal,temperature:host.hottestDie?.celsius,
        jobs:jobs,truncated:last.count > 4096,portsAvailable:ports != nil))
}
