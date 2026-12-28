import Foundation
import NetworkExtension
import Observation

struct Device: Decodable, Identifiable, Hashable {
    let id: UInt64
    let name, ip, path: String
    var online: Bool
    let exit, usingExit: Bool
    let sent, received: Int64

    var address: String { "\(name).rift" }
}

/// What "status" gives.
struct Account: Decodable {
    struct Status: Decodable {
        let connected: Bool
        /// The server no longer knows this device.
        let signedOut: Bool
        let name, note, exitProblem: String
        let ip: String?
        let devices: [Device]
        /// Ids of devices signed in to the account that don't have the network's key.
        let strangers: [UInt64]
    }

    let email, server, name: String?
    /// The name of the device chosen as an exit. It may have left since.
    let exit: String?
    let status: Status?
}

@Observable @MainActor
final class Model {
    private(set) var account: Account?
    private(set) var busy = false
    var problem: String?
    let vpn = Vpn()
    /// Tells when the tunnel has written a new status, so nothing has to keep looking.
    @ObservationIgnored private var watcher: DispatchSourceFileSystemObject?

    var signedIn: Bool { account?.email != nil }
    var devices: [Device] {
        var all = signedIn ? account?.status?.devices ?? [] : []
        if tunnel != .on { for i in all.indices { all[i].online = false } } // what was true when it stopped
        return all
    }
    var exits: [Device] { devices.filter(\.exit) }

    enum Tunnel { case off, connecting, on }
    var tunnel: Tunnel {
        switch vpn.status {
        case .connected: account?.status?.connected == true ? .on : .connecting
        case .connecting, .reasserting: .connecting
        default: .off
        }
    }

    init() {
        look()
        let folder = open(Core.folder.path, O_EVTONLY)
        if folder >= 0 {
            let w = DispatchSource.makeFileSystemObjectSource(fileDescriptor: folder, eventMask: .write, queue: .main)
            w.setEventHandler { [weak self] in MainActor.assumeIsolated { self?.changed() } }
            w.setCancelHandler { close(folder) }
            w.resume()
            watcher = w
        }
        Task { await vpn.load() }
    }

    /// `attempt` looks when it's done, and then it has the problem to show as well.
    private func changed() { if !busy { look() } }

    func look() {
        if let now: Account = try? Core.now(["do": "status"]) { account = now }
    }

    /// Runs something a person asked for, and keeps what went wrong for them to read.
    @discardableResult
    func attempt(_ f: () async throws -> Void) async -> Bool {
        (busy, problem) = (true, nil)
        defer {
            busy = false
            look()
        }
        do {
            try await f()
            return true
        } catch NEVPNError.configurationReadWriteFailed {
            problem = "Riftdoor can't connect without your permission to add a VPN. Turn it on again and choose Allow."
        } catch {
            problem = error.localizedDescription
        }
        return false
    }

    func turn(on: Bool) async { await attempt { try await vpn.turn(on: on, server: account?.server ?? "Riftdoor") } }

    func use(exit: String?) async {
        await attempt {
            try await Core.call(["do": "exit", "name": exit ?? NSNull()])
            vpn.changed()
        }
    }

    func rename(_ name: String) async {
        await attempt {
            try await Core.call(["do": "name", "name": name])
            vpn.changed()
        }
    }

    func logOut() async {
        await attempt {
            // First, since this goes through the tunnel too, and an exit that's away would hold it up.
            try await vpn.remove()
            let unconfirmed = try await Core.call(["do": "log_out"])
            if let unconfirmed {
                throw Core.Refusal(text: "This device is logged out, but the server didn't confirm it (\(unconfirmed)). Remove it from another device too", code: "other")
            }
        }
    }

    /// What code it takes, if it does.
    func deleteAccount(password: String, code: String) async -> CodeField.Kind? {
        await withCode {
            let online = tunnel == .on // otherwise what the tunnel hears next may be older than this
            do {
                try await Core.call(["do": "delete_account", "password": password, "code": code.isEmpty ? NSNull() : code])
            } catch let e as Core.Refusal where e.code == "other" && vpn.on && account?.exit != nil {
                // The exit leaves the network with the account, and may take the answer along. The tunnel asks around it.
                look()
                if !online || account?.status?.signedOut != true {
                    guard account?.status?.exitProblem.isEmpty == false else { throw e }
                    throw Core.Refusal(text: "\(e.text). The exit is away and this would go through it, so choose None and try again", code: e.code)
                }
            }
            try await vpn.remove()
            Core.clear() // it's all still there if the answer never came
        }
    }

    /// What code it takes, if it does.
    func signIn(new: Bool, email: String, password: String, code: String, name: String, server: String) async -> CodeField.Kind? {
        var command: [String: Any] = ["do": "sign_in", "new": new, "email": email, "password": password, "name": name]
        if !code.isEmpty { command["code"] = code }
        if !server.isEmpty { command["server"] = server }
        let asked = await withCode { try await Core.call(command) }
        if asked == .mail, !code.isEmpty { problem = "That code is wrong, or older than 15 minutes." }
        return asked
    }

    private func withCode(_ f: () async throws -> Void) async -> CodeField.Kind? {
        var asked: CodeField.Kind?
        await attempt {
            do { try await f() } catch let e as Core.Refusal {
                asked = CodeField.Kind(rawValue: e.code)
                if asked == nil { throw e }
            }
        }
        return asked
    }
}
