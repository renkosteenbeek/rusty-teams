import AppKit
import ApplicationServices
import Foundation

func fail(_ message: String) -> Never {
    FileHandle.standardError.write((message + "\n").data(using: .utf8)!)
    exit(1)
}

func mainWindow(pid: pid_t) -> (id: CGWindowID, bounds: CGRect)? {
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else { return nil }
    let windows = list.compactMap { info -> (CGWindowID, CGRect, CGFloat)? in
        guard let owner = info[kCGWindowOwnerPID as String] as? pid_t, owner == pid,
              let layer = info[kCGWindowLayer as String] as? Int, layer == 0,
              let number = info[kCGWindowNumber as String] as? CGWindowID,
              let boundsDict = info[kCGWindowBounds as String] as? NSDictionary,
              let bounds = CGRect(dictionaryRepresentation: boundsDict) else { return nil }
        return (number, bounds, bounds.width * bounds.height)
    }
    guard let largest = windows.max(by: { $0.2 < $1.2 }) else { return nil }
    return (largest.0, largest.1)
}

func activate(pid: pid_t) {
    NSRunningApplication(processIdentifier: pid)?.activate(options: [.activateAllWindows])
    usleep(300_000)
}

var targetPid: pid_t? = nil
var targetWindow: CGWindowID = 0

func post(_ event: CGEvent?) {
    guard let event else { return }
    if let pid = targetPid {
        if event.type == .leftMouseDown || event.type == .leftMouseUp || event.type == .rightMouseDown || event.type == .rightMouseUp {
            event.setIntegerValueField(.mouseEventClickState, value: 1)
        }
        if targetWindow != 0 {
            event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(targetWindow))
            event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(targetWindow))
        }
        event.postToPid(pid)
    } else {
        event.post(tap: .cghidEventTap)
    }
    usleep(20_000)
}

func click(at point: CGPoint, right: Bool) {
    let down: CGEventType = right ? .rightMouseDown : .leftMouseDown
    let up: CGEventType = right ? .rightMouseUp : .leftMouseUp
    let button: CGMouseButton = right ? .right : .left
    post(CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: button))
    post(CGEvent(mouseEventSource: nil, mouseType: down, mouseCursorPosition: point, mouseButton: button))
    post(CGEvent(mouseEventSource: nil, mouseType: up, mouseCursorPosition: point, mouseButton: button))
}

func type(_ text: String) {
    for scalar in text.unicodeScalars {
        var units = Array(String(scalar).utf16)
        let down = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true)
        down?.keyboardSetUnicodeString(stringLength: units.count, unicodeString: &units)
        post(down)
        let up = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: false)
        up?.keyboardSetUnicodeString(stringLength: units.count, unicodeString: &units)
        post(up)
    }
}

let keyCodes: [String: CGKeyCode] = [
    "return": 36, "tab": 48, "space": 49, "delete": 51, "escape": 53, "left": 123, "right": 124,
    "down": 125, "up": 126, "comma": 43, "a": 0, "b": 11, "k": 40, "n": 45, "v": 9, "z": 6,
]

func key(_ combo: String) {
    var flags: CGEventFlags = []
    var name = combo
    for part in combo.split(separator: "+").dropLast() {
        switch part {
        case "cmd": flags.insert(.maskCommand)
        case "shift": flags.insert(.maskShift)
        case "alt": flags.insert(.maskAlternate)
        case "ctrl": flags.insert(.maskControl)
        default: fail("unknown modifier \(part)")
        }
    }
    name = String(combo.split(separator: "+").last ?? "")
    guard let code = keyCodes[name] else { fail("unknown key \(name)") }
    let down = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: true)
    down?.flags = flags
    post(down)
    let up = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: false)
    up?.flags = flags
    post(up)
}

func attribute(_ element: AXUIElement, _ name: String) -> AnyObject? {
    var value: AnyObject?
    return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
}

func dump(_ element: AXUIElement, depth: Int, origin: CGPoint) {
    if depth > 40 { return }
    let role = attribute(element, kAXRoleAttribute) as? String ?? "?"
    let label = (attribute(element, kAXDescriptionAttribute) as? String)
        ?? (attribute(element, kAXTitleAttribute) as? String) ?? ""
    var valueText = ""
    if let value = attribute(element, kAXValueAttribute) {
        valueText = " value=\"\(String(describing: value).prefix(80))\""
    }
    var frameText = ""
    if let positionValue = attribute(element, kAXPositionAttribute), let sizeValue = attribute(element, kAXSizeAttribute) {
        var position = CGPoint.zero
        var size = CGSize.zero
        AXValueGetValue(positionValue as! AXValue, .cgPoint, &position)
        AXValueGetValue(sizeValue as! AXValue, .cgSize, &size)
        frameText = " @\(Int(position.x - origin.x)),\(Int(position.y - origin.y)) \(Int(size.width))x\(Int(size.height))"
    }
    print(String(repeating: "  ", count: depth) + role + (label.isEmpty ? "" : " \"\(label.prefix(60))\"") + valueText + frameText)
    for child in (attribute(element, kAXChildrenAttribute) as? [AXUIElement]) ?? [] {
        dump(child, depth: depth + 1, origin: origin)
    }
}

var arguments = Array(CommandLine.arguments.dropFirst())
guard arguments.count >= 2, let pid = pid_t(arguments.removeFirst()) else {
    fail("usage: macos-ui PID command...\n  wait | window | activate | background | shot OUT.png | screen OUT.png | click X Y | rightclick X Y | type TEXT | key COMBO | ax | sleep SECONDS")
}
while !arguments.isEmpty {
    let command = arguments.removeFirst()
    switch command {
    case "wait":
        let deadline = Date().addingTimeInterval(30)
        while mainWindow(pid: pid) == nil {
            if Date() > deadline { fail("no window for pid \(pid)") }
            usleep(200_000)
        }
    case "window":
        guard let window = mainWindow(pid: pid) else { fail("no window") }
        print("window \(window.id) \(Int(window.bounds.minX)),\(Int(window.bounds.minY)) \(Int(window.bounds.width))x\(Int(window.bounds.height))")
    case "activate":
        activate(pid: pid)
    case "background":
        targetPid = pid
        targetWindow = mainWindow(pid: pid)?.id ?? 0
    case "shot":
        guard let window = mainWindow(pid: pid) else { fail("no window") }
        let out = arguments.removeFirst()
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        task.arguments = ["-x", "-o", "-l\(window.id)", out]
        try task.run()
        task.waitUntilExit()
        print("shot \(out)")
    case "screen":
        guard let window = mainWindow(pid: pid) else { fail("no window") }
        let out = arguments.removeFirst()
        let rect = window.bounds.insetBy(dx: -8, dy: -8)
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        task.arguments = ["-x", "-R\(Int(rect.minX)),\(Int(rect.minY)),\(Int(rect.width)),\(Int(rect.height))", out]
        try task.run()
        task.waitUntilExit()
        print("screen \(out)")
    case "click", "rightclick":
        guard let window = mainWindow(pid: pid) else { fail("no window") }
        let x = Double(arguments.removeFirst())!
        let y = Double(arguments.removeFirst())!
        if targetPid == nil { activate(pid: pid) }
        click(at: CGPoint(x: window.bounds.minX + x, y: window.bounds.minY + y), right: command == "rightclick")
    case "type":
        type(arguments.removeFirst())
    case "key":
        key(arguments.removeFirst())
    case "sleep":
        usleep(useconds_t((Double(arguments.removeFirst()) ?? 1) * 1_000_000))
    case "ax":
        guard let window = mainWindow(pid: pid) else { fail("no window") }
        let app = AXUIElementCreateApplication(pid)
        AXUIElementSetAttributeValue(app, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
        usleep(500_000)
        for element in (attribute(app, kAXWindowsAttribute) as? [AXUIElement]) ?? [] {
            dump(element, depth: 0, origin: window.bounds.origin)
        }
    default:
        fail("unknown command \(command)")
    }
}
