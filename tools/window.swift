// Prints "id width height" of the first real window a process has on screen. Fails if there is none.
// With a number it must be that wide.
// With "wait" it looks until there is one, for at most thirty seconds, and prints how long the process took to get there.
import CoreGraphics
import Foundation

let pid = Int(CommandLine.arguments[1])!
let waits = CommandLine.arguments.count > 2 && CommandLine.arguments[2] == "wait"

let wanted = CommandLine.arguments.count > 2 ? Double(CommandLine.arguments[2]) : nil

func find() -> String? {
    let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    for window in windows {
        guard window[kCGWindowOwnerPID as String] as? Int == pid,
              window[kCGWindowLayer as String] as? Int == 0,
              let id = window[kCGWindowNumber as String] as? Int,
              let bounds = window[kCGWindowBounds as String] as? [String: Any],
              let width = bounds["Width"] as? Double, let height = bounds["Height"] as? Double,
              width > 400, height > 300, wanted == nil || width == wanted
        else { continue }
        return "\(id) \(Int(width)) \(Int(height))"
    }
    return nil
}

// When the process began, from the system, so that starting this program does not count.
func began() -> Double {
    var info = kinfo_proc()
    var size = MemoryLayout<kinfo_proc>.stride
    var name: [Int32] = [CTL_KERN, KERN_PROC, KERN_PROC_PID, Int32(pid)]
    sysctl(&name, 4, &info, &size, nil, 0)
    let time = info.kp_proc.p_starttime
    return Double(time.tv_sec) + Double(time.tv_usec) / 1e6
}

if waits {
    let start = began()
    while Date().timeIntervalSince1970 - start < 30 {
        if find() != nil {
            print(String(format: "%.2f", Date().timeIntervalSince1970 - start))
            exit(0)
        }
        usleep(5000)
    }
    exit(1)
}
guard let found = find() else { exit(1) }
print(found)
