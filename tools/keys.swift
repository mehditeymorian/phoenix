// Presses keys the way a keyboard does, for the test on a Mac.
//
//   keys shift shift cmd+shift+] escape
//
// A word that is only a modifier is tapped alone. With ~ behind it, a word stays down for two seconds. Leaves with 3 when the system does not allow it.
import CoreGraphics
import Foundation

let codes: [String: CGKeyCode] = [
    "shift": 56, "cmd": 55, "alt": 58, "ctrl": 59, "escape": 53, "enter": 36, "tab": 48, "space": 49,
    "]": 30, "[": 33, "o": 31, "e": 14, "a": 0, "f": 3, "w": 13, "1": 18, "2": 19, "f12": 111,
]
let flags: [String: CGEventFlags] = ["shift": .maskShift, "cmd": .maskCommand, "alt": .maskAlternate, "ctrl": .maskControl]

guard CGPreflightPostEventAccess() || CGRequestPostEventAccess() else { exit(3) }
let source = CGEventSource(stateID: .hidSystemState)

func press(_ code: CGKeyCode, _ down: Bool, _ held: CGEventFlags) {
    let event = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
    event.flags = held
    event.post(tap: .cghidEventTap)
    usleep(35_000)
}

for argument in CommandLine.arguments.dropFirst() {
    let word = argument.hasSuffix("~") ? String(argument.dropLast()) : argument
    let parts = word.split(separator: "+").map(String.init)
    var held: CGEventFlags = []
    for part in parts {
        guard let code = codes[part] else { fatalError("no key called \(part)") }
        if let flag = flags[part] { held.insert(flag) }
        press(code, true, held)
    }
    if word != argument { usleep(2_000_000) }
    for part in parts.reversed() {
        if let flag = flags[part] { held.remove(flag) }
        press(codes[part]!, false, held)
    }
    usleep(word == "shift" ? 90_000 : 700_000)
}
