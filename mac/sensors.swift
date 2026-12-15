import Foundation
import IOKit.ps

func batterySnapshot() -> (percent: Int?, charging: Bool?, source: String?) {
    var percent: Int?
    var charging: Bool?
    var source: String?
    if let snapshot = IOPSCopyPowerSourcesInfo()?.takeRetainedValue() {
        source = IOPSGetProvidingPowerSourceType(snapshot)?.takeUnretainedValue() as String?
        if let sources = IOPSCopyPowerSourcesList(snapshot)?.takeRetainedValue() {
            for item in sources as NSArray {
                guard let info = IOPSGetPowerSourceDescription(snapshot, item as CFTypeRef)?
                    .takeUnretainedValue() as? [String: Any], info["Type"] as? String == "InternalBattery" else { continue }
                if let current = info["Current Capacity"] as? Int, let max = info["Max Capacity"] as? Int,
                   max > 0, (0...max).contains(current) {
                    percent = Int((Double(current) * 100 / Double(max)).rounded())
                }
                charging = info["Is Charging"] as? Bool
                break
            }
        }
    }
    return (percent, charging, source)
}

struct Temperature: Encodable {
    let sensor: String
    let celsius: Double
}

// These optional IOKit symbols and sensor labels vary by hardware and macOS release.
func temperatures() -> [Temperature] {
    typealias Create = @convention(c) (CFAllocator?) -> Unmanaged<CFTypeRef>?
    typealias Match = @convention(c) (CFTypeRef, CFDictionary) -> Void
    typealias Services = @convention(c) (CFTypeRef) -> Unmanaged<CFArray>?
    typealias Property = @convention(c) (CFTypeRef, CFString) -> Unmanaged<CFTypeRef>?
    typealias Event = @convention(c) (CFTypeRef, Int32, Int64, Int32) -> Unmanaged<CFTypeRef>?
    typealias Value = @convention(c) (CFTypeRef, Int32) -> Double
    guard let library = dlopen("/System/Library/Frameworks/IOKit.framework/IOKit", RTLD_LAZY) else { return [] }
    defer { dlclose(library) }
    func symbol<T>(_ name: String, _: T.Type) -> T? {
        guard let address = dlsym(library, name) else { return nil }
        return unsafeBitCast(address, to: T.self)
    }
    guard let create = symbol("IOHIDEventSystemClientCreate", Create.self),
          let match = symbol("IOHIDEventSystemClientSetMatching", Match.self),
          let services = symbol("IOHIDEventSystemClientCopyServices", Services.self),
          let property = symbol("IOHIDServiceClientCopyProperty", Property.self),
          let event = symbol("IOHIDServiceClientCopyEvent", Event.self),
          let value = symbol("IOHIDEventGetFloatValue", Value.self),
          let client = create(nil)?.takeRetainedValue() else { return [] }
    match(client, ["PrimaryUsagePage": 0xff00, "PrimaryUsage": 5] as CFDictionary)
    guard let devices = services(client)?.takeRetainedValue() else { return [] }
    var readings: [Temperature] = []
    for device in devices as NSArray {
        let service = device as CFTypeRef
        guard let name = property(service, "Product" as CFString)?.takeRetainedValue() as? String,
              let reading = event(service, 15, 0, 0)?.takeRetainedValue() else { continue }
        let celsius = value(reading, 15 << 16)
        if (1...130).contains(celsius) && name.contains(" tdie") {
            readings.append(Temperature(sensor: name, celsius: celsius))
        }
    }
    return readings
}
