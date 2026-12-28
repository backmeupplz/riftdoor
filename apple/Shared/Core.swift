import CRiftdoor
import Foundation

/// include/riftdoor.h in Swift's terms, for the app and its tunnel extension alike.
enum Core {
    #if os(macOS)
    static let group = "ACWP4F58HZ.com.borodutch.riftdoor" // a Mac knows whose it is by the team in front
    #else
    static let group = "group.com.borodutch.riftdoor"
    #endif

    /// Where the account and its keys are. The app and the extension share it, and it stays out of backups: two devices with
    /// the same keys would keep pushing each other off the network.
    static let folder: URL = {
        #if targetEnvironment(simulator)
        let shared = URL.applicationSupportDirectory // there's no extension to share it with (Vpn.swift)
        #else
        guard let shared = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group) else {
            fatalError("signed without the app group \(group)")
        }
        #endif
        var folder = shared.appending(path: "riftdoor", directoryHint: .isDirectory)
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? folder.setResourceValues(values)
        return folder
    }()

    /// Whether there is an account here, even if its file can't be read.
    static var signedIn: Bool { FileManager.default.fileExists(atPath: folder.appending(path: "state.json").path) }

    /// Leaves nothing in the folder.
    static func clear() {
        for file in (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? [] {
            try? FileManager.default.removeItem(at: file)
        }
    }

    struct Refusal: LocalizedError {
        let text: String
        let code: String
        var errorDescription: String? { text.prefix(1).uppercased() + text.dropFirst() + (text.last == "." ? "" : ".") }
    }

    private struct Answer<T: Decodable>: Decodable {
        let ok: T?
        let error, code: String?
    }

    /// Waits for as long as the network takes, so not on the main thread, except for "status", which only reads files.
    static func now<T: Decodable>(_ command: [String: Any]) throws -> T? {
        let command = try JSONSerialization.data(withJSONObject: command)
        guard let text = riftdoor_call(folder.path, String(decoding: command, as: UTF8.self)) else { return nil }
        defer { riftdoor_free(text) }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let answer = try decoder.decode(Answer<T>.self, from: Data(String(cString: text).utf8))
        if let error = answer.error { throw Refusal(text: error, code: answer.code ?? "other") }
        return answer.ok
    }

    @discardableResult
    static func call(_ command: [String: Any]) async throws -> String? {
        try await withCheckedThrowingContinuation { done in
            DispatchQueue.global(qos: .userInitiated).async { done.resume(with: Result { try now(command) }) }
        }
    }
}

/// The running tunnel.
final class Tunnel {
    /// What the system is to set up.
    struct Settings: Decodable {
        let addresses, routes, dns, matchDomains: [String]
        let mtu: Int
    }

    private final class Callbacks {
        let configure: (Settings) -> Int32
        let ended: (String) -> Void
        init(_ configure: @escaping (Settings) -> Int32, _ ended: @escaping (String) -> Void) { (self.configure, self.ended) = (configure, ended) }
    }

    private var running: OpaquePointer?
    private let callbacks: Unmanaged<Callbacks>
    /// Nothing may use the pointer while it is freed, or after.
    private let queue = DispatchQueue(label: "riftdoor")

    /// Both are called on Riftdoor's own thread. `configure` gives the interface's descriptor, or -1.
    init(configure: @escaping (Settings) -> Int32, ended: @escaping (String) -> Void) {
        callbacks = .passRetained(Callbacks(configure, ended))
        running = riftdoor_start(Core.folder.path, { context, settings in
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            guard let context, let settings, let s = try? decoder.decode(Settings.self, from: Data(String(cString: settings).utf8)) else { return -1 }
            return Unmanaged<Callbacks>.fromOpaque(context).takeUnretainedValue().configure(s)
        }, { context, why in
            guard let context, let why else { return }
            Unmanaged<Callbacks>.fromOpaque(context).takeUnretainedValue().ended(String(cString: why))
        }, callbacks.toOpaque())
        if running == nil { ended("there's no memory left to run in") }
    }

    /// A command has changed something.
    func changed() { queue.async { [self] in running.map(riftdoor_changed) } }

    /// The device is on another network, or was asleep.
    func moved() { queue.async { [self] in running.map { riftdoor_moved($0, nil) } } }

    /// Waits until it has ended, so not on the main thread, which `configure` may be waiting for.
    func stop() {
        queue.sync {
            riftdoor_stop(running)
            if running != nil { callbacks.release() }
            running = nil
        }
    }
}
