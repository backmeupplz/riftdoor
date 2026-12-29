#if os(macOS)
import XCTest

/// The app and its real tunnel, in a virtual machine (apple/test-mac.sh).
@MainActor
final class MacTests: XCTestCase {
    private let app = XCUIApplication()

    private func see(_ text: String, line: UInt = #line) {
        let found = app.windows.firstMatch.staticTexts.matching(NSPredicate(format: "label CONTAINS %@ OR value CONTAINS %@", text, text)).firstMatch
        XCTAssert(found.waitForExistence(timeout: 60), "no \"\(text)\" in \(app.windows.firstMatch.debugDescription)", line: line)
    }

    private func type(_ text: String, into field: XCUIElement) {
        field.click()
        field.typeText(text)
    }

    /// Whether anything answers there.
    private func ping(_ host: String) throws -> Bool {
        let ping = Process()
        (ping.executableURL, ping.arguments) = (URL(filePath: "/sbin/ping"), ["-c", "1", "-t", "3", host])
        try ping.run()
        ping.waitUntilExit()
        return ping.terminationStatus == 0
    }

    private func until(_ what: String, line: UInt = #line, _ f: () throws -> Bool) rethrows {
        for _ in 0..<10 where try f() { return }
        XCTFail("never \(what)", line: line)
    }

    private func choose(exit: String) {
        app.windows.popUpButtons.firstMatch.click()
        app.windows.menuItems[exit].firstMatch.click()
    }

    func testTheTunnel() throws {
        continueAfterFailure = false
        let environment = ProcessInfo.processInfo.environment
        app.launch()
        app.radioButtons["Log In"].firstMatch.click()
        app.switches.firstMatch.click()
        type(try XCTUnwrap(environment["SERVER"]), into: app.textFields.element(boundBy: 2))
        type("me@example.com", into: app.textFields.firstMatch)
        type("correct horse battery", into: app.secureTextFields.firstMatch)
        app.buttons["submit"].click()
        see("Code")
        type(authenticatorCode, into: app.textFields.element(boundBy: 1))
        app.buttons["submit"].click()
        let allow = XCUIApplication(bundleIdentifier: "com.apple.UserNotificationCenter").buttons["Allow"].firstMatch
        if allow.waitForExistence(timeout: 20) { allow.click() }
        see("Connected")

        // Not the internet yet, where nobody has this address.
        try until("reached nas.rift") { try ping("nas.rift") }
        XCTAssertFalse(try ping("192.0.2.1"))
        choose(exit: "nas")
        see("All your internet traffic goes out through nas")
        try until("went through the exit") { try ping("192.0.2.1") }
        try until("reached nas.rift with the exit") { try ping("nas.rift") }
        app.windows.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'laptop,'")).firstMatch.click()
        see("Direct, ")
        if let shots = environment["SHOTS"], !shots.isEmpty {
            try app.windows.firstMatch.screenshot().pngRepresentation.write(to: URL(filePath: shots).appending(path: "mac.png"))
        }
        choose(exit: "None")
        try until("stopped using the exit") { try !ping("192.0.2.1") }

        app.windows.switches.firstMatch.click()
        see("Turn it on to reach your devices")
        XCTAssertFalse(try ping("nas.rift"))
        app.windows.switches.firstMatch.click()
        see("Connected")

        // Takes the VPN out of the system's settings too.
        app.buttons["Account"].firstMatch.click()
        app.sheets.buttons["Log Out"].firstMatch.click()
        app.sheets.sheets.buttons["Log Out"].firstMatch.click()
        see("One private network")
    }
}
#endif
