import NetworkExtension
import Observation

/// The tunnel as the app sees it: on, off, or on its way.
@Observable @MainActor
final class Vpn {
    private(set) var status = NEVPNStatus.invalid
    /// Whether the person wants it on. The system then starts it whenever there's traffic, also after a restart.
    private(set) var on = false

    #if targetEnvironment(simulator)
    // Simulators run no tunnel extensions. There the app goes online itself, with nobody at the interface's other end: enough
    // to see and test everything but traffic.
    @ObservationIgnored private var tunnel: Tunnel?

    func load() async { status = .disconnected }

    func reload() async {}

    func turn(on: Bool, server: String) async throws {
        self.on = on
        guard on else { return try await remove() }
        status = .connecting
        tunnel = Tunnel { [weak self] _ in
            var ends: [Int32] = [0, 0]
            socketpair(AF_UNIX, SOCK_DGRAM, 0, &ends)
            Task { @MainActor in self?.status = .connected }
            return ends[0]
        } ended: { [weak self] _ in
            Task { @MainActor in self?.status = .disconnected }
        }
    }

    func changed() { tunnel?.changed() }

    func remove() async throws {
        let tunnel = tunnel.take()
        await Task.detached { tunnel?.stop() }.value
        (status, on) = (.disconnected, false)
    }
    #else
    @ObservationIgnored private var manager: NETunnelProviderManager?

    func load() async {
        await reload()
        if !Core.signedIn { try? await remove() } // it would hold up all traffic, for nothing
        Task { for await _ in NotificationCenter.default.notifications(named: .NEVPNConfigurationChange).map({ _ in }) { await reload() } }
        for await _ in NotificationCenter.default.notifications(named: .NEVPNStatusDidChange).map({ _ in }) {
            look()
            if status == .connected { changed() } // what it was told on its way up may not have arrived
        }
    }

    /// Picks up what someone changed in the system's own settings too.
    func reload() async {
        if let all = try? await NETunnelProviderManager.loadAllFromPreferences() { manager = all.first }
        look()
    }

    private func look() {
        status = manager?.connection.status ?? .invalid
        on = manager.map { $0.isEnabled && $0.isOnDemandEnabled } ?? false
    }

    func turn(on: Bool, server: String) async throws {
        let m = if let manager { manager } else { try await NETunnelProviderManager.loadAllFromPreferences().first ?? NETunnelProviderManager() }
        let tunnel = NETunnelProviderProtocol()
        tunnel.providerBundleIdentifier = "com.borodutch.riftdoor.tunnel"
        tunnel.serverAddress = server
        // A network can hand out routes, and must not lead traffic around the tunnel with them. Nor by calling addresses its
        // own: the system would leave those outside, so the tunnel says itself what stays there (PacketTunnelProvider).
        (tunnel.enforceRoutes, tunnel.excludeLocalNetworks) = (true, false)
        (m.protocolConfiguration, m.localizedDescription) = (tunnel, "Riftdoor")
        (m.onDemandRules, m.isOnDemandEnabled) = ([NEOnDemandRuleConnect()], on)
        if on { m.isEnabled = true }
        try await m.saveToPreferences()
        try await m.loadFromPreferences() // a new one can't be started otherwise
        manager = m
        defer { look() }
        if on { try m.connection.startVPNTunnel() } else { m.connection.stopVPNTunnel() }
    }

    func changed() { try? (manager?.connection as? NETunnelProviderSession)?.sendProviderMessage(Data()) }

    /// Takes the tunnel out of the system's settings, which stops it.
    func remove() async throws {
        if manager == nil { manager = try await NETunnelProviderManager.loadAllFromPreferences().first }
        guard let manager else { return }
        manager.isOnDemandEnabled = false // or it starts again at once
        try? await manager.saveToPreferences()
        manager.connection.stopVPNTunnel()
        for _ in 0..<50 where ![.disconnected, .invalid].contains(manager.connection.status) { try? await Task.sleep(for: .milliseconds(100)) }
        try await manager.removeFromPreferences()
        self.manager = nil
        look()
    }
    #endif
}
