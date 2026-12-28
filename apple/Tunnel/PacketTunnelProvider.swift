import Network
import NetworkExtension
import os

/// The packet tunnel: Riftdoor's core between the system's interface and the network, for as long as the system runs it.
final class PacketTunnelProvider: NEPacketTunnelProvider {
    private let log = Logger(subsystem: "com.borodutch.riftdoor", category: "tunnel")
    private let monitor = NWPathMonitor()
    private var tunnel: Tunnel?
    /// To be called once the tunnel is up, or can't be.
    private var started: ((Error?) -> Void)?
    private var network: [String]?

    override func startTunnel(options: [String: NSObject]? = nil, completionHandler: @escaping (Error?) -> Void) {
        DispatchQueue.main.async { [self] in
            started = completionHandler
            tunnel = Tunnel(configure: { [unowned self] in configure($0) }, ended: { [weak self] in self?.ended($0) })
            monitor.pathUpdateHandler = { [weak self] in self?.look($0) }
            monitor.start(queue: .main)
        }
    }

    override func stopTunnel(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {
        monitor.cancel()
        DispatchQueue.global().async { [self] in
            tunnel?.stop()
            completionHandler()
        }
    }

    /// The app has changed something.
    override func handleAppMessage(_ message: Data, completionHandler: ((Data?) -> Void)? = nil) {
        tunnel?.changed()
        completionHandler?(nil)
    }

    override func wake() { tunnel?.moved() }

    /// Our own interface comes and goes too, which is no other network.
    private func look(_ path: Network.NWPath) {
        let now = path.availableInterfaces.filter { $0.type != .other }.map(\.name) + path.gateways.map { "\($0)" }
        if let network, network != now { tunnel?.moved() }
        network = now
    }

    private func configure(_ s: Tunnel.Settings) -> Int32 {
        let settings = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: "127.0.0.1") // has to be there, and leads nowhere
        settings.mtu = s.mtu as NSNumber
        let (addresses, routes) = (s.addresses.map(Subnet.init), s.routes.map(Subnet.init).flatMap(\.halves))
        let (v4, v6) = (addresses.filter { !$0.v6 }, addresses.filter(\.v6))
        settings.ipv4Settings = NEIPv4Settings(addresses: v4.map(\.ip), subnetMasks: v4.map(\.mask))
        settings.ipv4Settings?.includedRoutes = routes.filter { !$0.v6 }.map { NEIPv4Route(destinationAddress: $0.ip, subnetMask: $0.mask) }
        if !v6.isEmpty {
            settings.ipv6Settings = NEIPv6Settings(addresses: v6.map(\.ip), networkPrefixLengths: v6.map { $0.length as NSNumber })
            settings.ipv6Settings?.includedRoutes = routes.filter(\.v6).map { NEIPv6Route(destinationAddress: $0.ip, networkPrefixLength: $0.length as NSNumber) }
        }
        if routes.contains(where: { $0.length == 1 }) {
            // An exit takes everything but private addresses, as on a computer. The first eight are 10.0.0.0/8 without our
            // 10.213.0.0/16, or the system would leave a part of that to a network that claims it.
            settings.ipv4Settings?.excludedRoutes = ["10.0.0.0/9", "10.128.0.0/10", "10.192.0.0/12", "10.208.0.0/14", "10.212.0.0/16",
                                                     "10.214.0.0/15", "10.216.0.0/13", "10.224.0.0/11", "172.16.0.0/12", "192.168.0.0/16", "169.254.0.0/16", "224.0.0.0/24", "255.255.255.255/32"]
                .map(Subnet.init).map { NEIPv4Route(destinationAddress: $0.ip, subnetMask: $0.mask) }
            settings.ipv6Settings?.excludedRoutes = ["fe80::/10", "fc00::/7", "ff02::/16"]
                .map(Subnet.init).map { NEIPv6Route(destinationAddress: $0.ip, networkPrefixLength: $0.length as NSNumber) }
        }
        settings.dnsSettings = NEDNSSettings(servers: s.dns)
        settings.dnsSettings?.matchDomains = s.matchDomains

        let done = DispatchSemaphore(value: 0)
        var refused: Error?
        setTunnelNetworkSettings(settings) {
            refused = $0
            done.signal()
        }
        // The system sometimes never says that it's done, and is.
        if done.wait(timeout: .now() + 5) == .success, let refused {
            log.error("the system refused: \(refused.localizedDescription, privacy: .public)")
            return -1
        }
        guard let fd = interface() else { return -1 }
        DispatchQueue.main.async { [self] in finish(nil) }
        return dup(fd)
    }

    /// The system's interface is a socket of this process that knows its own name. It gives no other way to it than one
    /// that copies every packet once more.
    private func interface() -> Int32? {
        (0..<1024).first { fd in
            var (name, length) = ([CChar](repeating: 0, count: Int(IFNAMSIZ)), socklen_t(IFNAMSIZ))
            return getsockopt(fd, 2 /* SYSPROTO_CONTROL */, 2 /* UTUN_OPT_IFNAME */, &name, &length) == 0 && String(cString: name).hasPrefix("utun")
        }
    }

    /// It ended by itself: the device was removed from the account, say. On demand the system would start it again at once,
    /// for the same answer over and over, so it hears of it only after a while. The app shows why in the meantime.
    private func ended(_ why: String) {
        log.error("\(why, privacy: .public)")
        DispatchQueue.main.asyncAfter(deadline: .now() + 30) { [weak self] in
            self?.finish(Core.Refusal(text: why, code: "other"))
        }
    }

    private func finish(_ error: Error?) {
        if let started {
            self.started = nil
            started(error)
        } else if let error {
            cancelTunnelWithError(error)
        }
    }
}

/// "10.213.0.0/16", as the system wants it.
struct Subnet {
    let ip: String
    let length: Int
    var v6: Bool { ip.contains(":") }
    var mask: String { [24, 16, 8, 0].map { String((UInt64(0xffff_ffff) << (32 - length)) >> $0 & 255) }.joined(separator: ".") }

    /// With `enforceRoutes`, macOS lets nothing through a tunnel that has the default route itself.
    var halves: [Subnet] {
        guard length == 0 else { return [self] }
        return (v6 ? ["::/1", "8000::/1"] : ["0.0.0.0/1", "128.0.0.0/1", "10.213.0.0/16"]).map(Subnet.init)
    }

    init(_ text: String) {
        let parts = text.split(separator: "/")
        (ip, length) = (String(parts[0]), Int(parts[1])!) // from tun.rs, which writes nothing else
    }
}
