# Design

One crate, one binary. `node.rs` is a running device, `server.rs` the server, `crypto.rs` every key, `proto.rs` what goes over the wire, `account.rs` what a person does with an account, `tun.rs` everything that touches the operating system. The same crate is the library that phone apps are written on: `phone.rs` is its C interface, which [include/riftdoor.h](include/riftdoor.h) explains, and `dns.rs` answers for names there.

## Who is trusted

Your devices, and your password. The server, the networks in between and whoever records your traffic today to decrypt it later are not.

## Keys

- **Network key**: 32 random bytes made at signup. Every device of the account has it; the server only has it sealed. It proves that something comes from one of your devices.
- **Password**: Argon2id (64 MiB, 3 passes, salted with the email address) turns it into two unrelated keys on the device. `auth` logs in, and the server stores a salted hash of it. `wrap` seals the network key, and never leaves the device.
- **Device key**: each device's own X25519 key for WireGuard. The private half never leaves it.
- **Pair key**: the preshared key of each pair's WireGuard tunnel, from HKDF over the network key and a fresh ML-KEM-768 exchange. A pair makes a new one when either device restarts and every hour it is in use.

## What protects what

**Traffic** is WireGuard ([boringtun](https://github.com/cloudflare/boringtun)), whether it goes directly or through the server. WireGuard's own key exchange is X25519, which a quantum computer would break, but its preshared key goes into every session key. So opening a recording takes both a broken X25519 and that hour's ML-KEM secret, which both ends have thrown away. Stealing the network key later doesn't help.

**Who is on the other end** is proven twice: by the device's X25519 key, and by the network key inside the preshared key. The second one holds against a quantum computer too.

**The device list** comes from the server, but each device's entry (its name, WireGuard key and whether it offers an exit) is sealed with the network key and bound to its id and address. The server can't read, change, swap or invent entries.

**Setting up a direct path** happens in messages sealed with the network key, bound to their sender and receiver. Addresses are used only after a sealed ping to them came back.

**The connection to the server** is TLS 1.3 with X25519MLKEM768 as the only key exchange offered, so a server without it is refused rather than used with less. The certificate itself is classical, as all public ones are today: forging one needs a quantum computer at the time of the attack, and would gain what the server already has.

**Inside the network**, a packet is accepted only from the address of the device that sent it, or from the internet if that device is the exit in use. A device forwards nothing unless it offers an exit.

**Names on a phone** are answered inside the tunnel, at two addresses that no device takes (10.213.255.254 and .253) and that only the phone itself can ask. A question about a `.rift` name never leaves the phone, whether there is such a device or not. Android sends us every other question too. Those go unchanged to the resolvers the network gave the phone, or through the exit while one is in use. If that exit is away, they wait like all other traffic.

## What the server sees

Email addresses, IP addresses, how many devices you have and when they're online, which of them talk through the relay, how much and when, and each device's place in 10.213.0.0/16. Not names, keys, contents, or anything about traffic that goes directly.

## Known limits

- The server can try to guess a password against its hash or the sealed network key, at Argon2id's price for each guess. The 12-character minimum is there for this, and a password manager is better.
- A removed device still knows the network key. The server stops serving it at once and the others drop its tunnels, but a removed device *and* a dishonest server together could rejoin. Changing the password doesn't change the network key. Until rotation exists, the way out is a new account.
- The server can hide a change (show a device as it was before, or not announce a removal), delay or drop messages, and disconnect you.
- Through an exit, DNS goes to 9.9.9.9 and 1.1.1.1, unencrypted from the exit on.
- With an exit chosen, traffic goes out normally between Riftdoor's start and the first connection to the exit. On a phone that is every time the tunnel starts, also after the system has killed it.
- On Android, "Private DNS" with a provider's name sends every question to that provider, `.rift` names included, and they don't resolve. With the automatic setting they do, but questions that Android would have encrypted to a resolver that can do that go to it in the open, since we speak plain DNS.
- A phone resolves names over UDP only, so an answer that doesn't fit one packet is lost. Addresses fit.
- A phone's system may suspend it while it sleeps. The others then see it as offline until it wakes.
- WireGuard doesn't hide that it is WireGuard. A network that blocks it leaves the relay, which looks like HTTPS.
- The post-quantum parts come from [ml-kem](https://github.com/RustCrypto/KEMs), which hasn't been audited; the X25519 half doesn't depend on it.

## Choices

- **Rust**, because the same small static binary has to run on a phone, a router and a server.
- **WireGuard** rather than a protocol of our own: the part that carries traffic is the part to reinvent last.
- **One connection to the server** does everything: login, the device list, setting up paths and the relay. It is an HTTP request that upgrades to our own frames, so it works behind any proxy and on any network that allows the web. One UDP port tells devices their public address.
- **Commands and the running device talk through two files**: commands write `state.json`, the device writes `status.json`. There is no socket and no local API to secure.
- **Names go in the hosts file.** It needs no DNS server and works offline. Phones have none, hence the small resolver above.
- **A phone's system owns the address, routes and DNS**, so the library works them out and the app only applies them. What keeps traffic from leaking, such as IPv6 going into the tunnel with an exit in use, is then decided in one place for every system.
- **Nothing runs while nothing is in use.** A device looks after its tunnels twice a second while there is traffic. Two minutes after the last of it, a computer goes down to a look at its files and its network addresses, once a second at most. A phone doesn't even do that, since its app says when something changed: about ten minutes later, when the last tunnel has expired, all that is left is one small message to the server every 45 seconds.
- **10.213.0.0/16** rather than 100.64.0.0/10, so Riftdoor runs next to Tailscale.
