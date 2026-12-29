import CryptoKit
import XCTest

/// RFC 6238, for the key that the network has.
var authenticatorCode: String {
    let step = withUnsafeBytes(of: UInt64(Date.now.timeIntervalSince1970 / 30).bigEndian) { Data($0) }
    let mac = Array(HMAC<Insecure.SHA1>.authenticationCode(for: step, using: SymmetricKey(data: Data("12345678901234567890".utf8))))
    let at = Int(mac[19] & 15)
    let number = mac[at..<at + 4].reduce(0) { $0 << 8 | UInt32($1) } & 0x7fff_ffff
    return String(format: "%06d", number % 1_000_000)
}

#if os(iOS)
/// Drives the app against the network that `a_network_for_apps` in tests/network.rs runs (apple/test.sh starts both).
@MainActor
final class Tests: XCTestCase {
    private let app = XCUIApplication()
    private let password = "correct horse battery"
    private var shots = 0

    override func setUp() {
        continueAfterFailure = false
        XCUIDevice.shared.orientation = .portrait
    }

    private func see(_ text: String, _ within: TimeInterval = 20, line: UInt = #line) {
        let found = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@ OR value CONTAINS %@", text, text)).firstMatch
        XCTAssert(found.waitForExistence(timeout: within), "no \"\(text)\" in \(app.debugDescription)", line: line)
    }

    private func type(_ text: String, into field: XCUIElement, line: UInt = #line) {
        XCTAssert(field.waitForExistence(timeout: 5), "no field \(field)", line: line)
        if !field.isHittable { app.swipeUp() }
        field.tap()
        let there = field.value as? String ?? ""
        field.typeText((there == field.placeholderValue ? "" : String(repeating: "\u{8}", count: there.count)) + text)
    }

    private func press(_ name: String, line: UInt = #line) {
        let button = app.buttons[name].firstMatch
        if !button.waitForExistence(timeout: 3) { app.swipeUp() } // a list has only the rows on the screen
        XCTAssert(button.waitForExistence(timeout: 10), "no button \(name) in \(app.debugDescription)", line: line)
        if !button.isHittable { app.swipeUp() }
        button.tap()
    }

    /// Kept only if apple/test.sh was told where.
    private func shoot(_ name: String) throws {
        guard let folder = ProcessInfo.processInfo.environment["SHOTS"], !folder.isEmpty else { return }
        shots += 1
        try XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(filePath: folder).appending(path: "\(shots)-\(name).png"))
    }

    private func useServer() throws {
        let own = app.switches["Use my own server"].firstMatch
        app.swipeUp() // it can be half under the edge, which counts as hittable
        own.switches.firstMatch.exists ? own.switches.firstMatch.tap() : own.tap()
        type(try XCTUnwrap(ProcessInfo.processInfo.environment["SERVER"], "run this with apple/test.sh") + "\n", into: app.textFields["https://vpn.example.com"])
    }

    func testANewAccount() throws {
        app.launch()
        try shoot("welcome")
        try useServer()
        type("new@example.com", into: app.textFields["Email"])
        type("short", into: app.secureTextFields["Password"])
        type("short", into: app.secureTextFields["Password again"])
        app.typeText("\n")
        press("submit")
        see("could try to guess")
        try shoot("refused")
        type(password, into: app.secureTextFields["Password"])
        type(password, into: app.secureTextFields["Password again"])
        app.typeText("\n")
        press("submit")
        see("We mailed a code to new@example.com")
        // What's typed in has to survive another size class, as when an iPhone Duo unfolds. The largest iPhones have both.
        XCUIDevice.shared.orientation = .landscapeLeft
        sleep(2) // while it turns
        try shoot("mail-landscape")
        XCUIDevice.shared.orientation = .portrait
        see("We mailed a code to new@example.com")
        type("000000000000", into: app.textFields["Code from the mail"])
        press("submit")
        see("That code is wrong")
        try shoot("mail")
        let mail = try String(contentsOfFile: XCTUnwrap(ProcessInfo.processInfo.environment["MAIL"]), encoding: .utf8)
        type(String(try XCTUnwrap(mail.split(separator: "code: ").last).prefix(12)), into: app.textFields["Code from the mail"])
        press("submit")
        see("Connected")
        see("Nothing else is here yet")
        try shoot("alone")
        press("Account")
        press("Delete Account…")
        type("wrong horse battery", into: app.secureTextFields["Password"])
        press("Delete Account")
        try shoot("denied")
        see("Wrong")
        type(password, into: app.secureTextFields["Password"])
        press("Delete Account")
        see("One private network")
    }

    func testANetwork() throws {
        app.launch()
        app.segmentedControls.buttons["Log In"].tap()
        try useServer()
        type("me@example.com", into: app.textFields["Email"])
        type(password + "\n", into: app.secureTextFields["Password"])
        press("submit")
        type("000000", into: app.textFields["Code from your authenticator app"])
        press("submit")
        see("That code is wrong")
        type(authenticatorCode, into: app.textFields["Code from your authenticator app"])
        press("submit")
        see("Connected")
        see("laptop")
        try shoot("devices")

        app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Exit'")).firstMatch.tap()
        press("nas")
        see("All your internet traffic goes out through nas")
        try shoot("exit")
        app.staticTexts["laptop"].firstMatch.tap()
        see("laptop.rift")
        see("Direct, ")
        try shoot("device")
        XCUIDevice.shared.orientation = .landscapeLeft
        see("laptop.rift")
        try shoot("landscape")
        XCUIDevice.shared.orientation = .portrait
        let back = app.buttons["BackButton"].firstMatch // none where both panes fit
        if back.waitForExistence(timeout: 3) { back.tap() }

        press("Account")
        see("me@example.com")
        try shoot("account")
        type("pocket", into: app.textFields["Name"])
        press("Rename")
        press("Done")
        see("pocket.rift")
        app.switches.matching(NSPredicate(format: "label BEGINSWITH 'Connected'")).firstMatch.switches.firstMatch.tap()
        see("Turn it on to reach your devices")
        try shoot("off")

        press("Account")
        press("Log Out")
        see("its keys are deleted")
        app.buttons.matching(identifier: "Log Out").allElementsBoundByIndex.last(where: \.isHittable)?.tap() // not the one behind
        see("One private network")
    }
}
#endif
