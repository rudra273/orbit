import AppKit
import ApplicationServices
import CoreImage
import ScreenCaptureKit

struct Input: Decodable {
  let kind: String
  var x: Double?
  var y: Double?
  var dx: Int32?
  var dy: Int32?
  var key: String?
  var text: String?
  var count: Int64?
  var modifiers: [String]?
}

func desktopAvailable() -> Bool {
  guard let info = CGSessionCopyCurrentDictionary() as? [String: Any] else { return false }
  return info["CGSSessionScreenIsLocked"] as? Bool != true
    && info[kCGSessionOnConsoleKey as String] as? Bool == true
    && info[kCGSessionLoginDoneKey as String] as? Bool == true
}

final class Controls {
  let bounds: CGRect
  private var held: CGPoint?
  private let source = CGEventSource(stateID: .privateState)
  static let keys: [String: CGKeyCode] = [
    "Enter": 36, "Tab": 48, "Escape": 53, "Backspace": 51, "Delete": 117,
    "Left": 123, "Right": 124, "Down": 125, "Up": 126, "Space": 49,
    "a": 0, "c": 8, "v": 9, "x": 7, "z": 6, "f": 3, "s": 1, "t": 17, "w": 13, "r": 15,
  ]

  init(bounds: CGRect) { self.bounds = bounds }
  func point(_ input: Input) -> CGPoint? {
    guard let x = input.x, let y = input.y, (0...1).contains(x), (0...1).contains(y) else {
      return nil
    }
    return CGPoint(
      x: bounds.minX + x * (bounds.width - 1), y: bounds.minY + y * (bounds.height - 1))
  }
  func mouse(_ type: CGEventType, _ p: CGPoint, right: Bool = false, count: Int64 = 1) {
    let event = CGEvent(
      mouseEventSource: source, mouseType: type, mouseCursorPosition: p,
      mouseButton: right ? .right : .left)
    event?.setIntegerValueField(.mouseEventClickState, value: count)
    event?.post(tap: .cghidEventTap)
  }
  func release() {
    if let p = held {
      mouse(.leftMouseUp, p)
      held = nil
    }
  }
  func apply(_ input: Input) {
    switch input.kind {
    case "text":
      guard let text = input.text, text.utf16.count <= 1024 else { return }
      for char in text {
        let chars = Array(String(char).utf16)
        for down in [true, false] {
          let event = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: down)
          event?.flags = []
          event?.keyboardSetUnicodeString(stringLength: chars.count, unicodeString: chars)
          event?.post(tap: .cghidEventTap)
        }
      }
    case "key":
      guard let code = Self.keys[input.key ?? ""] else { return }
      var flags: CGEventFlags = []
      for mod in input.modifiers ?? [] {
        switch mod {
        case "cmd": flags.insert(.maskCommand)
        case "shift": flags.insert(.maskShift)
        case "ctrl": flags.insert(.maskControl)
        case "opt": flags.insert(.maskAlternate)
        default: return
        }
      }
      func postKey(_ key: CGKeyCode, _ down: Bool, _ modifiers: CGEventFlags) {
        let event = CGEvent(keyboardEventSource: source, virtualKey: key, keyDown: down)
        event?.flags = modifiers
        event?.post(tap: .cghidEventTap)
      }
      // Match the extended arrow-key flags used by macOS Spaces shortcuts.
      let switchSpace = (code == 123 || code == 124) && flags == .maskControl
      if switchSpace {
        postKey(59, true, .maskControl)
        flags.formUnion([.maskNumericPad, .maskSecondaryFn])
      }
      postKey(code, true, flags)
      postKey(code, false, flags)
      if switchSpace { postKey(59, false, []) }
    case "up": release()
    default:
      guard let p = point(input) else { return }
      switch input.kind {
      case "click", "right":
        release()
        let right = input.kind == "right"
        let count: Int64 = input.count == 2 ? 2 : 1
        mouse(.mouseMoved, p)
        mouse(right ? .rightMouseDown : .leftMouseDown, p, right: right, count: count)
        mouse(right ? .rightMouseUp : .leftMouseUp, p, right: right, count: count)
      case "down":
        release()
        mouse(.mouseMoved, p)
        mouse(.leftMouseDown, p)
        held = p
      case "move":
        if held != nil {
          held = p
          mouse(.leftMouseDragged, p)
        } else {
          mouse(.mouseMoved, p)
        }
      case "scroll":
        mouse(.mouseMoved, p)
        let event = CGEvent(
          scrollWheelEvent2Source: source, units: .pixel, wheelCount: 2,
          wheel1: max(-800, min(800, input.dy ?? 0)), wheel2: max(-800, min(800, input.dx ?? 0)),
          wheel3: 0)
        event?.location = p
        event?.post(tap: .cghidEventTap)
      default: break
      }
    }
  }
}

final class Capture: NSObject, SCStreamOutput, SCStreamDelegate {
  private let context = CIContext(options: [.cacheIntermediates: false])
  private let color = CGColorSpace(name: CGColorSpace.sRGB)!
  var stream: SCStream?
  func start(_ id: CGDirectDisplayID) async throws {
    let content = try await SCShareableContent.excludingDesktopWindows(
      false, onScreenWindowsOnly: true)
    guard let display = content.displays.first(where: { $0.displayID == id }) else {
      throw CocoaError(.fileNoSuchFile)
    }
    let config = SCStreamConfiguration()
    let scale = min(1.0, 1440 / Double(max(display.width, display.height)))
    config.width = Int(Double(display.width) * scale)
    config.height = Int(Double(display.height) * scale)
    config.minimumFrameInterval = CMTime(value: 1, timescale: 12)
    config.showsCursor = true
    config.queueDepth = 3
    config.pixelFormat = kCVPixelFormatType_32BGRA
    let filter = SCContentFilter(display: display, excludingWindows: [])
    let capture = SCStream(filter: filter, configuration: config, delegate: self)
    try capture.addStreamOutput(
      self, type: .screen, sampleHandlerQueue: DispatchQueue(label: "orbit.live.frames"))
    stream = capture
    try await capture.startCapture()
  }
  func stream(_ stream: SCStream, didStopWithError error: Error) {
    DispatchQueue.main.async { Live.stop() }
  }
  func stream(
    _ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType
  ) {
    autoreleasepool {
      guard type == .screen, sample.isValid,
        let info = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
          as? [[SCStreamFrameInfo: Any]],
        let status = info.first?[.status] as? Int, status == SCFrameStatus.complete.rawValue,
        let buffer = sample.imageBuffer, desktopAvailable(),
        let jpeg = context.jpegRepresentation(
          of: CIImage(cvPixelBuffer: buffer), colorSpace: color,
          options: [
            CIImageRepresentationOption(
              rawValue: kCGImageDestinationLossyCompressionQuality as String): 0.65
          ]),
        jpeg.count < 4_000_000
      else { return }
      var size = UInt32(jpeg.count).bigEndian
      FileHandle.standardOutput.write(Data(bytes: &size, count: 4))
      FileHandle.standardOutput.write(jpeg)
    }
  }
}

@main
final class Live: NSObject {
  static let instance = Live()
  let capture = Capture()
  var controls: Controls?
  var indicator: NSStatusItem?
  var escape: Any?
  static func stop() {
    instance.controls?.release()
    exit(0)
  }
  @objc func endSession() { Self.stop() }
  func serve() {
    let id = CGMainDisplayID()
    let bounds = CGDisplayBounds(id)
    controls = Controls(bounds: bounds)
    indicator = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
    indicator?.button?.title = "🔴 Orbit Live · Stop"
    indicator?.button?.target = self
    indicator?.button?.action = #selector(endSession)
    escape = NSEvent.addGlobalMonitorForEvents(matching: .keyDown) { event in
      if event.keyCode == 53 && event.modifierFlags.contains([.control, .option]) { Live.stop() }
    }
    _ = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { _ in
      if !desktopAvailable() || id != CGMainDisplayID() || bounds != CGDisplayBounds(id)
        || !AXIsProcessTrusted()
      {
        Live.stop()
      }
    }
    DispatchQueue.global().async {
      while let line = readLine() {
        guard let input = try? JSONDecoder().decode(Input.self, from: Data(line.utf8)) else {
          break
        }
        DispatchQueue.main.sync {
          guard desktopAvailable(), bounds == CGDisplayBounds(id) else {
            Live.stop()
            return
          }
          self.controls?.apply(input)
        }
      }
      DispatchQueue.main.async { Live.stop() }
    }
    Task {
      do { try await capture.start(id) } catch { DispatchQueue.main.async { Live.stop() } }
    }
  }
  static func main() {
    let arg = CommandLine.arguments.dropFirst().first
    if arg == "test" {
      let c = Controls(bounds: CGRect(x: 0, y: 0, width: 1440, height: 900))
      precondition(c.point(Input(kind: "click", x: 1, y: 1)) == CGPoint(x: 1439, y: 899))
      precondition(c.point(Input(kind: "click", x: -1, y: 0)) == nil)
      precondition(c.point(Input(kind: "click", x: 0.5, y: 0.5)) == CGPoint(x: 719.5, y: 449.5))
      print("Display mapping passed")
      return
    }
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    let screen = CGPreflightScreenCaptureAccess()
    let input = AXIsProcessTrusted()
    if arg == "status" || arg == "serve" {
      print("screen=\(screen) input=\(input) unlocked=\(desktopAvailable())")
      fflush(stdout)
      guard arg == "serve", screen, input, desktopAvailable() else { return }
      instance.serve()
      app.run()
      return
    }
    app.activate(ignoringOtherApps: true)
    let alert = NSAlert()
    alert.messageText = "Set up Orbit Live"
    alert.informativeText =
      "Screen Recording: \(screen ? "allowed" : "needed")\nAccessibility: \(input ? "allowed" : "needed")\n\nEnable Orbit Live in both Privacy & Security settings. A signed-in Orbit owner can then view and control your main display during a live session. Click the red menu bar item or press Control–Option–Escape to stop."
    alert.addButton(withTitle: screen && input ? "Done" : "Request permissions")
    alert.addButton(withTitle: "Cancel")
    if alert.runModal() == .alertFirstButtonReturn {
      if !screen { _ = CGRequestScreenCaptureAccess() }
      if !input {
        _ = AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
      }
    }
  }
}
