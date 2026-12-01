// Temporary probe (removed before merge): drive Chrome's DevTools on macOS the way ssoxy-capture
// does on Windows and print what the Accessibility API shows at each step.
// usage: swift devtools_probe.swift <chrome pid> <shots dir>
import AppKit
import ApplicationServices
import Foundation

let pid = pid_t(CommandLine.arguments[1])!
let shots = CommandLine.arguments[2]
let app = AXUIElementCreateApplication(pid)
AXUIElementSetMessagingTimeout(AXUIElementCreateSystemWide(), 2.0)

func log(_ s: String) { print(s); fflush(stdout) }
func attr(_ e: AXUIElement, _ n: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, n as CFString, &v) == .success ? v : nil
}
func str(_ e: AXUIElement, _ n: String) -> String { (attr(e, n) as? String) ?? "" }
func kids(_ e: AXUIElement) -> [AXUIElement] { (attr(e, kAXChildrenAttribute) as? [AXUIElement]) ?? [] }
func frame(_ e: AXUIElement) -> CGRect? {
    guard let p = attr(e, kAXPositionAttribute), let s = attr(e, kAXSizeAttribute) else { return nil }
    var pt = CGPoint.zero, sz = CGSize.zero
    AXValueGetValue(p as! AXValue, .cgPoint, &pt)
    AXValueGetValue(s as! AXValue, .cgSize, &sz)
    return CGRect(origin: pt, size: sz)
}
func url(_ e: AXUIElement) -> String {
    if let u = attr(e, "AXURL") { return (u as? URL)?.absoluteString ?? "\(u)" }
    return ""
}
func describe(_ e: AXUIElement) -> String {
    let f = frame(e).map { "\(Int($0.minX)),\(Int($0.minY)) \(Int($0.width))x\(Int($0.height))" } ?? "-"
    return "\(str(e, kAXRoleAttribute))/\(str(e, kAXSubroleAttribute)) title='\(str(e, kAXTitleAttribute))' desc='\(str(e, kAXDescriptionAttribute))' url='\(url(e))' frame=\(f)"
}
func dump(_ e: AXUIElement, _ depth: Int, _ max: Int, filter: ((AXUIElement) -> Bool)? = nil) {
    if depth > max { return }
    if filter == nil || filter!(e) { log(String(repeating: "  ", count: depth) + describe(e)) }
    for k in kids(e).prefix(60) { dump(k, depth + 1, max, filter: filter) }
}
func all(_ e: AXUIElement, _ depth: Int = 0, _ max: Int = 30) -> [AXUIElement] {
    if depth > max { return [] }
    return [e] + kids(e).flatMap { all($0, depth + 1, max) }
}
func shot(_ name: String) {
    let p = Process(); p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    p.arguments = ["-x", "\(shots)/\(name).png"]; try? p.run(); p.waitUntilExit()
    log("shot \(name)")
}
// Modifiers go down and up as real key events (as enigo does); a flag alone leaves them "held".
let src = CGEventSource(stateID: .hidSystemState)
func post(_ code: CGKeyCode, _ down: Bool, _ flags: CGEventFlags) {
    let e = CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: down)!
    e.flags = flags; e.post(tap: .cghidEventTap); usleep(30000)
}
func key(_ code: CGKeyCode, _ flags: CGEventFlags = []) {
    var mods: [(CGKeyCode, CGEventFlags)] = []
    if flags.contains(.maskCommand) { mods.append((55, .maskCommand)) }
    if flags.contains(.maskAlternate) { mods.append((58, .maskAlternate)) }
    if flags.contains(.maskShift) { mods.append((56, .maskShift)) }
    var held: CGEventFlags = []
    for (m, f) in mods { held.insert(f); post(m, true, held) }
    post(code, true, held); post(code, false, held)
    for (m, f) in mods.reversed() { held.remove(f); post(m, false, held) }
}
func type(_ s: String) {
    for ch in s.utf16 {
        for down in [true, false] {
            let e = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: down)!
            var c = ch; e.keyboardSetUnicodeString(stringLength: 1, unicodeString: &c)
            e.flags = []; e.post(tap: .cghidEventTap); usleep(15000)
        }
    }
}
func rightClick(_ p: CGPoint) {
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left)!.post(tap: .cghidEventTap)
    usleep(50000)
    CGEvent(mouseEventSource: nil, mouseType: .rightMouseDown, mouseCursorPosition: p, mouseButton: .right)!.post(tap: .cghidEventTap)
    usleep(30000)
    CGEvent(mouseEventSource: nil, mouseType: .rightMouseUp, mouseCursorPosition: p, mouseButton: .right)!.post(tap: .cghidEventTap)
}
func frontmost() -> Bool { (attr(app, "AXFrontmost") as? Bool) ?? false }
func menuItems() -> [AXUIElement] {
    all(app, 0, 12).filter { str($0, kAXRoleAttribute) == "AXMenuItem" && !isMenuBar($0) }
}
func isMenuBar(_ e: AXUIElement) -> Bool {
    var cur: AXUIElement? = e
    for _ in 0..<12 {
        guard let c = cur else { return false }
        if str(c, kAXRoleAttribute) == "AXMenuBar" { return true }
        cur = attr(c, kAXParentAttribute).map { $0 as! AXUIElement }
    }
    return false
}
let cmd = CGEventFlags.maskCommand, opt = CGEventFlags.maskAlternate, shift = CGEventFlags.maskShift

log("trusted=\(AXIsProcessTrusted())")
for _ in 0..<20 where !frontmost() {
    AXUIElementSetAttributeValue(app, "AXFrontmost" as CFString, kCFBooleanTrue); usleep(300000)
}
log("frontmost=\(frontmost())")
let win = attr(app, kAXFocusedWindowAttribute) as! AXUIElement
log("window: " + describe(win))
key(37, cmd); usleep(400000); type("http://127.0.0.1:8765/login"); key(36); sleep(3)
log("after nav title='\(str(win, kAXTitleAttribute))'")
shot("1-loaded")
log("--- tree before DevTools (depth 7)"); dump(win, 0, 7)
key(34, [cmd, opt]); sleep(5)
shot("2-devtools")
log("--- tree after DevTools (depth 9, groups/webareas/splitters)")
dump(win, 0, 9, filter: { ["AXWebArea", "AXGroup", "AXSplitter", "AXScrollArea", "AXWindow"].contains(str($0, kAXRoleAttribute)) })
log("windows of app:"); for w in (attr(app, kAXWindowsAttribute) as? [AXUIElement]) ?? [] { log("  " + describe(w)) }
key(35, [cmd, shift]); usleep(800000); type("Show Network"); usleep(800000); shot("3-cmdmenu"); key(36); sleep(2)
key(15, [cmd, shift]); sleep(3)
shot("4-reloaded")
log("web areas before AXManualAccessibility: \(all(win, 0, 25).filter { str($0, kAXRoleAttribute) == "AXWebArea" }.count)")
let setRes = AXUIElementSetAttributeValue(app, "AXManualAccessibility" as CFString, kCFBooleanTrue)
log("set AXManualAccessibility -> \(setRes.rawValue)")
let setRes2 = AXUIElementSetAttributeValue(app, "AXEnhancedUserInterface" as CFString, kCFBooleanTrue)
log("set AXEnhancedUserInterface -> \(setRes2.rawValue)"); sleep(4)
let areas = all(win, 0, 25).filter { str($0, kAXRoleAttribute) == "AXWebArea" }
log("web areas:"); for a in areas { log("  " + describe(a)) }
if let d = areas.first(where: { url($0).hasPrefix("devtools") }) {
    let texts = all(d, 0, 45).filter { ["AXRow", "AXCell", "AXStaticText", "AXLink"].contains(str($0, kAXRoleAttribute)) }
    log("devtools rows/cells/texts: \(texts.count)")
    for t in texts where str(t, kAXValueAttribute).contains("login") || str(t, kAXTitleAttribute).contains("login") || str(t, kAXDescriptionAttribute).contains("login") {
        log("  login-ish: " + describe(t) + " value='\(str(t, kAXValueAttribute))'")
    }
}
guard let dt = areas.first(where: { url($0).hasPrefix("devtools") }) ?? areas.last, let dtf = frame(dt) else { log("no devtools web area"); exit(1) }
let pagef = areas.first(where: { !url($0).hasPrefix("devtools") }).flatMap { frame($0) }
log("devtools frame=\(dtf) page frame=\(String(describing: pagef))")
// Same rule as Windows: DevTools is the widest strip of its area the page leaves uncovered.
var area = dtf
if let p = pagef, p.intersects(dtf), p != dtf {
    let strips = [CGRect(x: p.maxX, y: dtf.minY, width: dtf.maxX - p.maxX, height: dtf.height),
                  CGRect(x: dtf.minX, y: dtf.minY, width: p.minX - dtf.minX, height: dtf.height),
                  CGRect(x: dtf.minX, y: p.maxY, width: dtf.width, height: dtf.maxY - p.maxY)]
    area = strips.max(by: { $0.width * $0.height < $1.width * $1.height })!
}
log("scan area=\(area)")
let x = area.minX + min(40, area.width / 4)
var y = area.minY + 30
var found = false
while y < area.maxY - 20 {
    rightClick(CGPoint(x: x, y: y)); usleep(700000)
    let items = menuItems()
    let names = items.map { str($0, kAXTitleAttribute) }
    log("probe y=\(Int(y)) items=\(names.joined(separator: "|"))")
    if let copy = items.first(where: { str($0, kAXTitleAttribute) == "Copy" && !kids($0).isEmpty }) {
        log("row menu at y=\(Int(y)); Copy: " + describe(copy))
        shot("5-rowmenu")
        NSPasteboard.general.clearContents(); NSPasteboard.general.setString("SENTINEL", forType: .string)
        let a1 = AXUIElementPerformAction(copy, kAXPressAction as CFString)
        log("press Copy -> \(a1.rawValue)"); usleep(800000)
        shot("6-submenu")
        let sub = menuItems().map { str($0, kAXTitleAttribute) }
        log("items after Copy: \(sub.joined(separator: "|"))")
        if let curl = menuItems().first(where: { str($0, kAXTitleAttribute).hasPrefix("Copy as cURL") }) {
            var names: CFArray?
            AXUIElementCopyActionNames(curl, &names)
            log("curl item: " + describe(curl) + " actions=\((names as? [String]) ?? [])")
            let a2 = AXUIElementPerformAction(curl, kAXPressAction as CFString)
            log("press curl -> \(a2.rawValue)"); sleep(2)
            log("CLIPBOARD:\n" + (NSPasteboard.general.string(forType: .string) ?? "<none>"))
        }
        found = true
        break
    }
    if !items.isEmpty { key(53); usleep(300000) }
    y += 12
}
log("found=\(found)")
shot("7-final")
// Would enabling web accessibility put the DevTools rows on AX? Measure, for the record.
AXUIElementSetAttributeValue(app, "AXManualAccessibility" as CFString, kCFBooleanTrue); sleep(2)
let rows = all(dt, 0, 40).filter { ["AXRow", "AXCell", "AXStaticText"].contains(str($0, kAXRoleAttribute)) }
log("with AXManualAccessibility: \(rows.count) rows/cells/texts under DevTools; first: " + rows.prefix(8).map { describe($0) }.joined(separator: " || "))
