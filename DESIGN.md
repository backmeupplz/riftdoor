# Design

One crate, one binary, and the apps on top. `node.rs` is a running device, `server.rs` the server, `crypto.rs` every key, `proto.rs` what goes over the wire, `account.rs` what a person does with an account, `passkey.html` the page a passkey is used on, `mail.rs` the one mail a server sends, `tun.rs` everything that touches the operating system, with `windows.rs` for how Windows does it. The same crate is the library that phone apps are written on: `phone.rs` is its C interface, which [include/riftdoor.h](include/riftdoor.h) explains, and `dns.rs` answers for names there. `android/` is the app for Android, and `apple/` the one for iPhone, iPad and Mac.

## Who is trusted

Your devices, and your password. The server, the networks in between and whoever records your traffic today to decrypt it later are not. The one exception is yours to make: if you use a passkey, you trust the page the server gives your browser while it is open.

## Keys

- **Network key**: 32 random bytes made at signup, and again whenever a device is removed or the password changes. Every device of the account has it; the server only has it sealed. It proves that something comes from one of your devices.
- **Password**: Argon2id (64 MiB, 3 passes, salted with the server's host and the email address) turns it into two unrelated keys on the device. `auth` logs in to that one server, which stores a salted hash of it. `wrap` seals the vault, and never leaves the device in the open. It does leave it sealed if you add a passkey.
- **Vault**: what the server keeps for you under `wrap`: the network key, marks of the last 32 network keys before it, and a random root key made at signup. The root key is only ever in memory, while you sign in, remove a device or change the password.
- **Passkey**: gives the server's page a 32-byte secret of its own ([WebAuthn's PRF extension](https://w3c.github.io/webauthn/#prf-extension)), always the same one. HKDF turns it into an `auth` and a `wrap` key: the server stores a hash of the first, and the password's `wrap` sealed with the second. So a passkey opens whatever vault the password does, the one from after a removal too, and changing the password ends every passkey. The secret can't be guessed, so it needs no Argon2.
- **Change key**: opens new network keys on one device. HKDF makes it from the root key, the device's id and its WireGuard key, so a device can't work out another's, and whoever has the password or a passkey can make all of them.
- **Member key**: shows that a device was given the network key of the moment by someone with the password. It is made like the change key, but from that network key too, so each new one brings another.
- **Device key**: each device's own X25519 key for WireGuard. The private half never leaves it.
- **Pair key**: the preshared key of each pair's WireGuard tunnel, from HKDF over the network key and a fresh ML-KEM-768 exchange. A pair makes a new one when either device restarts and every hour it is in use, as long as the server passes the exchange on.
- **Message key**: seals what a pair of devices says outside WireGuard, from HKDF over the network key and the X25519 of their device keys. No other device has it.

## What protects what

**Traffic** is WireGuard ([boringtun](https://github.com/cloudflare/boringtun)), whether it goes directly or through the server. WireGuard's own key exchange is X25519, which a quantum computer would break, but its preshared key goes into every session key. So opening a recording takes both a broken X25519 and that exchange's ML-KEM secret, which both ends drop when they make the next one. Stealing the network key later doesn't help.

**Who is on the other end** is proven by the device's X25519 key. The network key inside the preshared key proves on top of that, even against a quantum computer, that it is a device this account has, or had until the network key last changed.

**The device list** comes from the server, but each device's entry (its name, WireGuard key and whether it offers an exit) is sealed with the network key and bound to its id and address. The server can't read, change or invent entries. Each device picks its own address, at random, and keeps it. If the server says that address is taken, the device picks another, but only seven times until it is signed in anew, so the server can't wait for the one it wants. Each of the others remembers, for as long as it is signed in, whose key it first saw at an address, and refuses any other there, even after the first device is gone. Of two devices with the same name neither gets it, and the bare name leads nowhere. So nothing is delivered to one device in place of another.

**Removing a device** makes a new network key, on the device where you run `riftdoor remove` and type the password. That device seals the new key to each remaining one under its change key, and seals the others' entries again under the new key. The server swaps all of it in at once, with the new vault, and only if the vault and the second factor are still the ones this started from. A device it wasn't given a new key for is signed out. Changing the password does the same without removing anyone.

- *The removed device* has the old network key and its own change key, and neither opens anything new. It can't make up a key change either. Having the old network key isn't enough to ask for one, since only the password leads to the other devices' change keys.
- *A device that was away* gets the latest key as soon as it connects, before the list of the others, however many changes it missed (up to 32). Every tunnel and every message key from before is dropped at that moment. The exit it chose stays chosen, and traffic waits for it.
- *There is no way back.* A new key comes with marks of the ones before it, and a device takes it only if its own key is among them. So the server can't send an old one again, and can't bring in one made on a device that it had kept from hearing of an earlier change. A device keeps the new key in a file of its own (`network.key`), so that a command saving `state.json` can't undo it.
- *Entries prove themselves.* Every device has the network key, so that alone doesn't show who sealed an entry. Each entry also carries a proof, made with the device's member key over its id, address, name, key and exit. The device you remove from checks it, so nobody can rename another device to have you remove the wrong one. A removed device can't prove itself again, even with a second stolen device that did get the next network key: neither of them is given the member key that takes. Riftdoor names the devices without a valid proof and stops, unless you add `--force`, which signs them out. A name or address that fits two devices stops it too.

All of this is symmetric cryptography, so a quantum computer doesn't change it, and sealing to a device needs no public key of it.

**Setting up a direct path** happens in messages sealed with the pair's message key, bound to their sender and receiver. Addresses are used only after a sealed ping to them came back, and are dropped for the relay when traffic sent there gets no answer.

**An exit** takes all internet traffic, or it goes nowhere, from the moment it is chosen until `riftdoor exit off`. It is remembered by its key, so the server can't put another device in its place. That holds while the exit or the server is away, when Riftdoor stops or crashes, and when another device or the server signs this one out. The routes and firewall rules that block traffic outlive the process, and are checked every five seconds. Around the exit go only Riftdoor's own packets and private addresses on the local network, IPv6's (`fe80::/10` and `fc00::/7`) among them, but no lookups on port 53. On a Mac and on Windows so do local multicast and broadcast, on Windows the system's own requests for an address (DHCP), and on a Mac root's TCP connections to the addresses, up to eight, where the Riftdoor server has answered. On a phone nothing but Riftdoor's own packets does, so its local network is out of reach. Public addresses always go through, because a hostile network can hand out routes for those. If any of this can't be set up, `riftdoor exit` fails and `riftdoor status` says so.

**Being an exit** gives your other devices the internet, not the machine's own local network, and lets in only answers.

**From the passkey page to the command line**, the secret travels as a code that a person copies, sealed with X25519 and AES-256-GCM to a key the command line made for that one time. The public half is in the part of the link after `#`, which browsers don't send, and the private half never leaves the command line. So a clipboard's history, which may well have both the link and the code, opens nothing with them. A quantum computer could, but only with both of them, and neither is sent over the network by us. The page's own rules (CSP) stop its script from loading or fetching anything, though the server that sets them could change them. A passkey answers only to the server's own domain and the names below it, only after a finger, face or PIN, so a login with one asks for no authenticator code.

**An email address** is confirmed, on a server that sends mail, by a code that has to come back before there is an account. The code is an HKDF over the address, the password's `auth` key and the time, under a key the server makes at each start. It is asked for at signup and nowhere else: mail can't log anyone in, change a password or open a network key.

**The connection to the server** is TLS 1.3 with X25519MLKEM768 as the only key exchange offered, so a server without it is refused rather than used with less. The certificate itself is classical, as all public ones are today: forging one needs a quantum computer at the time of the attack, and would gain what the server already has, which includes giving browsers the passkey page.

**Inside the network**, a packet is accepted only from the address of the device that sent it, or from a public internet address if that device is the exit in use. Riftdoor forwards nothing unless the device offers an exit. The device's address can't be reached or used from any other network it is on (on Linux this needs iptables or nft). That is checked every five seconds too, and `riftdoor status` warns when it can't be set up. It doesn't cover what runs on the device itself: containers and virtual machines whose traffic it translates use its address, as its programs do.

**Names on a phone** are answered inside the tunnel, at two addresses that no device takes (10.213.255.254 and .253) and that only the phone itself can ask. A question about a `.rift` name never leaves the phone, whether there is such a device or not. Android sends us every other question too. Those go unchanged to the resolvers the network gave the phone, or through the exit while one is in use. If that exit is away, they wait like all other traffic.

**On a computer**, only root can read the keys. The service runs with the two capabilities it needs on Linux, and from a file that only root can change. `status.json` is readable by every user of the machine: it has device names, their public keys, their addresses in the network and how much they send, but not where they are. On Windows, root is administrators and the system. The keys are files that these own and only these can open, in Program Files, where nobody else can write: in ProgramData any user could have made the folder first and kept a hand in it.

**On Android**, the keys are in the app's own folder, which other apps can't read, and which backups and moves to a new phone leave out. The app has no libraries besides this one and Kotlin's own, and no code but its screens and what Android wants from a VPN. If the system kills it, it comes back by itself, also after a restart or an update. Until then traffic goes out as if there were no Riftdoor.

**In the app for iPhone, iPad and Mac**, the keys are in a folder that the system opens to the app and its tunnel alone, readable after the first unlock and left out of backups. The system itself enforces the tunnel's routes, so neither routes that a network hands out nor addresses it claims for itself take traffic away from the tunnel. That was measured with IPv4 on a Mac, and iPhones and iPads get the same settings. Around an exit go private addresses, local multicast and broadcast, as on a computer, and a program that asks the local network's own resolver reaches it.

## What the server holds against its users

Accounts don't trust each other, and anyone can make one. Every request and relayed packet is checked against the device it comes from at that moment, so a removed device or a deleted account loses its open connections too. Account and device ids are random and never used again.

Wrong passwords are counted by the network they come from, not by account, so nobody can lock an owner out, and an email address without an account gets the same answer as a wrong password. Wrong two-factor codes count by account, since they take the right password: ten an hour. Signing up does tell whether an address already has an account, except on a server that confirms addresses: there only whoever reads its mail learns that. Such a server sends at most 5 mails an hour to one address, 50 for one network and 1,000 in all.

Everything has a limit: 1,000 devices in an account, 10,000 connections and 500 from one network, 32 MB waiting for an account's slow devices and 1 GB for everyone's, 20 seconds to take a frame, 2 minutes to sign in. A request may have 8 KB before signing in and 64 KB after. Only a new network key, which takes the password, may have up to 4 MB, and that counts as waiting. A device that signs in and never comes up is forgotten after an hour, or when the network key changes, and one that comes up without the network key shows as a warning in `riftdoor status`.

A copy of the database has email addresses, sealed records and network keys, and hashes of tokens, passwords and what passkeys log in with. Two-factor keys are in it sealed with the password's `auth`.

## Releases

CI builds a release once, on git.borodutch.com, and can't sign it. The release key is only on a maintainer's side (`packaging/sign.sh`), as is the one that signs the Android app, without which Android refuses an update. This repository's CI has none for the package managers either (`packaging/publish.sh`), and only the owner can push to `main` or push `v*` tags. The signature is on the release's `SHA256SUMS`, and the key's public half is in the [install script](docs/install).

- **The install script** checks that signature, so changing the files on GitHub, where it downloads them, isn't enough to change what it installs. It refuses to replace a version with an older one, but on a new machine it can't tell that a newer one exists. GitHub builds the container image after the same check.
- **Homebrew, Scoop and the AUR** have the signed checksums in the package itself, so with them you also trust those three package repositories.
- **apt and dnf** check a different key, the package registry's on git.borodutch.com, which signs whatever is uploaded there.
- **Nix** builds from the source you point it at.

The release key isn't on git.borodutch.com, but whoever takes over that server can still change the apt and dnf packages, the Homebrew formula, the Scoop manifest, the container image, what CI builds for the next release, and the source that the website (install script included) and Nix get through GitHub's copy. Nix only takes a new one when you update the flake. The owner's other projects count too: the CI of some of them holds a token that can push to the owner's repositories and packages there, and the key to the AUR account that `riftdoor-bin` is in. So whoever takes over one of those can change all of this and the AUR package.

What runs as root should be root's. The folder Homebrew or Scoop installs to belongs to a user, and any program of theirs could replace what's in it, so from there or anywhere like it `riftdoor install` gives the service a copy that only root can change.

## What the server sees

Email addresses, IP addresses, how many passkeys you have, how many devices you have and when they're online, which of them talk to each other and when, how much of that goes through the relay, and each device's place in 10.213.0.0/16. Not names, keys, contents, or how much goes directly.

## Known limits

- The server can try to guess a password against its hash or the sealed network key, at Argon2id's price for each guess. The 12-character minimum is there for this, and a password manager is better.
- Whoever uses a passkey trusts the server's page while it is open. A dishonest server could serve one that keeps the secret, and with it open the vault. The command line can't check what a browser was given. An account that never uses a passkey isn't exposed to this.
- Browsers let any page on the server's domain, on any port, or on a name below it ask for the same secret, with one touch of the passkey. So a server needs a name of its own (`riftdoor.example.com`, not `example.com`) that nothing else runs on or below.
- A passkey can be phished like a password, though with more work: someone would have to send you a link to the real page and then get the code it shows from you. The page says so.
- Whoever knows the password can add a passkey, and it works until the password changes, though `riftdoor remove` doesn't end it. `riftdoor passkey` counts them and `riftdoor passkey off` removes them all. A dishonest server can ignore that, and a passkey it kept goes on opening the vault, later ones too, until the password changes.
- A dishonest server could keep what a passkey opened after the password changed, and with it let the passkey into the old network. So delete old passkeys where they are kept, as `riftdoor password` says, and compare the fingerprints after signing in.
- A device that hasn't heard of a removal goes on trusting the old network key, and with it the removed device. The server can keep it from hearing, and so can anyone who blocks its connection to the server. `riftdoor status` shows a fingerprint of the network key, which must be the same on all your devices and different after each change.
- A device that signs in after a removal can be given the old vault by a dishonest server, for as long as the password is the same. Its fingerprint is then the old one. So after losing a device, change the password too, on the same device that you removed it from: another one might not have heard of the removal, and would then start from the old network key.
- Someone who has two of your devices can let the first back in with the second, until you remove that one too.
- A device can call itself anything, and a dishonest server can leave devices out. `riftdoor remove` and `riftdoor password` therefore end with the names of the devices that got the new key, which is the list to check.
- Whoever had the password or a passkey, *and* the vault it opened, which takes signing in with it or a dishonest server, has the root key. Changing the password doesn't take that back. If a dishonest server also helps them, they can follow every later network key, and the way out is a new account.
- `riftdoor logout` doesn't change the network key: it deletes it from the device that leaves. If a stolen device is gone from the list because someone logged it out, change the password, which changes the network key as well.
- A device that misses more than 32 changes has to sign in again, and so does one that signed in but never ran before the next change.
- On Windows, a power cut within moments of a change can leave a device with the network key from before. It gets the new one when it next connects, unless the server is dishonest.
- An account from version 0.1 has no root key until its first change. That change signs its other devices out.
- The server can hide a change (show a device as it was before, or not announce a removal), delay or drop messages, and disconnect you. By dropping them, or playing old ones again, it can also keep a pair on its last key. A removed device that works with the server can use up addresses in the memory of others that haven't heard of the removal, until they are signed in anew.
- Keys that are no longer used are dropped, but not wiped from memory everywhere: boringtun keeps the preshared key in plain memory.
- Through an exit, DNS goes to 9.9.9.9 and 1.1.1.1, unencrypted from the exit on.
- With an exit chosen, a Mac's traffic goes out normally between its start and Riftdoor's, and a phone's, or that of a Mac with the app, whenever the tunnel isn't up: before the app starts it, and after it crashed or the system has killed it. Android's "Block connections without VPN", next to "Always-on VPN", closes that gap. Without an exit it blocks the internet altogether. On Linux with systemd, Riftdoor blocks it before the network comes up. On Windows the rules are the system's own and outlive a restart, so remove Riftdoor with `riftdoor uninstall`, or they stay behind. In a test, two restarts let nothing new out, but what Windows does in the moment before its packet filter runs is up to Windows. If something else removes the rules (on a Mac, `riftdoor exit off` with an exit in use does for a second), some five seconds pass before they're back. A rule that another program puts before ours, and that lets more in, isn't noticed.
- On Android, a VPN is for one user of the device. What runs in a work profile, in a private space or as another user (a restricted profile aside) goes around the exit, whatever "Block connections without VPN" says there.
- A machine that offers an exit forwards packets for its local network as well, as any router does, unless its firewall says otherwise. Forwarding is turned off again with the offer, except where containers or virtual machines came to need it.
- An exit blocks other VPNs, Tailscale included, while it's in use.
- The app for iPhone, iPad and Mac has no firewall. What "Inside the network" says about other networks is up to the system there: on a Mac, someone on the same local network may reach what listens on the device's Riftdoor address, or send it a packet that claims to be from another of your devices.
- On a Mac, a program of the same user can read the app's keys if that user lets it: the system asks when it first reaches for another app's data. The command line's keys take root.
- On Windows, the rules don't see what WSL 2 and other virtual machines send. The routes take it through the exit while Riftdoor runs, but it goes out in the open when Riftdoor doesn't, or by a narrower route that the local network hands out.
- On Windows, that another network can't reach the device's address is Windows' own doing, not a rule of ours: it takes a packet for an address only from the interface that has it. If that was turned off (`weakhostreceive`), or perhaps where the machine shares its connection, the services on it can be reached there too, and `riftdoor status` doesn't tell.
- Names are in the hosts file only while Riftdoor runs. One that isn't there, such as a removed device's, is looked up like any other, so the DNS server sees it and can answer it.
- On Android, "Private DNS" with a provider's name sends every question to that provider, `.rift` names included, and they don't resolve. With the automatic setting they do, but questions that Android would have encrypted to a resolver that can do that go to it in the open, since we speak plain DNS.
- A phone resolves names over UDP only, so an answer that doesn't fit one packet is lost. Addresses fit.
- A phone's system may suspend it while it sleeps. The others then see it as offline until it wakes.
- WireGuard doesn't hide that it is WireGuard. A network that blocks it leaves the relay, which looks like HTTPS.
- The post-quantum parts come from [ml-kem](https://github.com/RustCrypto/KEMs), which hasn't been audited; the X25519 half doesn't depend on it.

## Choices

- **Rust**, because the same small static binary has to run on a phone, a router and a server.
- **WireGuard** rather than a protocol of our own: the part that carries traffic is the part to reinvent last.
- **One connection to the server** does everything: login, the device list, setting up paths and the relay. It is an HTTP request that upgrades to our own frames, so it works behind any proxy and on any network that allows the web. One UDP port tells devices their public address.
- **Commands and the running device talk through two files**: commands write `state.json`, the device writes `status.json` (and keeps its own address, the others' and the server's in `memory.json`, and a new network key in `network.key`, which a command writes too). There is no socket and no local API to secure.
- **A code to copy from the passkey page**, rather than a page that calls back to the command line: it works when the browser is on another machine, as it is for most servers, and there is no local port to secure.
- **The server doesn't check a passkey's signature.** It checks the PRF secret, as it does a password. A signature would add nothing, since whoever has the secret can open the vault as well, and it would take parsers for several key formats.
- **A new password ends the passkeys** rather than moving them along. Someone changes it because the old one may be known, and whoever knew it could have added a passkey.
- **Names go in the hosts file.** It needs no DNS server and works offline. Phones have none, hence the small resolver above.
- **The app for iPhone, iPad and Mac is SwiftUI without any library but this one.** Its switch is the system's own VPN switch, set to connect on demand, so the tunnel comes back after a restart or a crash without the app. The app reads `status.json` when it changes, and keeps nothing itself.
- **[Wintun](https://www.wintun.net)** on Windows, which loads only signed drivers. Its DLL is WireGuard's own signed build, version 0.14.1, unchanged in `wintun/` and in the binary, which writes it next to `state.json` to load it.
- **A phone's system owns the address, routes and DNS**, so the library works them out and the app only applies them. What keeps traffic from leaking, such as IPv6 going into the tunnel with an exit in use, is then decided in one place for every system.
- **The Android app is plain Kotlin on Android's own views**, with a few lines of C between it and the library. Two screens don't need the libraries that Android apps usually bring along.
- **Nothing runs while nothing is in use.** A device looks after its tunnels twice a second while there is traffic. Two minutes after the last of it, a computer goes down to a look at its files and its network addresses, once a second at most. A phone doesn't even do that, since its app says when something changed: about ten minutes later, when the last tunnel has expired, all that is left is one small message to the server every 45 seconds.
- **10.213.0.0/16** rather than 100.64.0.0/10, so Riftdoor runs next to Tailscale.
