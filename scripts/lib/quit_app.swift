// Asks the app with the given pid to quit, the way its Quit menu item would,
// so Ottam can still ask about working agents. Quitting by name or bundle id
// could hit another copy. Exits 1 when the request can't be sent.
//
// This can't tell whether the user then cancels: an Apple event that waits for
// the answer needs Automation permission.
import AppKit

guard CommandLine.arguments.count == 2,
      let pid = pid_t(CommandLine.arguments[1]),
      let app = NSRunningApplication(processIdentifier: pid),
      app.terminate()
else { exit(1) }
