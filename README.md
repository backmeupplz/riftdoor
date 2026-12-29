# Riftdoor

Riftdoor joins your phones, computers and servers into one private network, wherever each of them is. It is a single static binary of about 4 MB that is both the device and the server, it encrypts everything against quantum computers as well as ordinary ones, and you can use our free cloud or run your own server.

```sh
curl -fsSL https://riftdoor.com/install | sh
sudo riftdoor signup      # on the first device; `sudo riftdoor login` on the others
sudo riftdoor install     # run in the background, now and at every start
```

On Windows, in a terminal opened as administrator, and with no `sudo`:

```powershell
irm https://riftdoor.com/install.ps1 | iex
```

Before you delete it there, run `riftdoor uninstall`. Otherwise a chosen exit keeps holding traffic back, even after a restart. Windows' own firewall still decides what your other devices reach on this one, so a program there, or even a ping, may need a rule in it.

On Android, install `riftdoor.apk` from the [latest release](https://github.com/backmeupplz/riftdoor/releases/latest), or add this repository to [Plain APK](https://plainapk.com), which keeps it up to date.

It's also [in Homebrew, apt, dnf, the AUR, Nix and Scoop](#packages). Every device then reaches the others at `<name>.rift`:

```sh
riftdoor status
ssh me@nas.rift
```

## What it does

- **Direct connections.** Two devices behind different routers find a direct path between them, and use an encrypted relay through the server where a network allows nothing else.
- **Exits.** `sudo riftdoor offer-exit on` on one device and `sudo riftdoor exit <name>` on another sends all of the second one's internet traffic out through the first, DNS included. Until `sudo riftdoor exit off`, that traffic goes through the exit or nowhere: also when the exit is away, or Riftdoor stops or crashes. On Linux, using an exit needs iproute2, and being one needs iptables or nft.
- **Accounts.** An email address and a password, with an authenticator code if you turn it on (`sudo riftdoor 2fa on`). With a passkey (`sudo riftdoor passkey on`), a new device needs neither: `sudo riftdoor login --passkey` gives a link to open in any browser that has your passkeys. Nobody can reset the password, because it's what unlocks your network.
- **Removing a device.** `sudo riftdoor remove <name>` takes the password and gives the devices that stay a new network key. A lost device's old key is worthless with each of them once it has the new one, and devices that are off get theirs when they come back. `sudo riftdoor password` changes that key too, and ends your passkeys, so add new ones after it.
- **A server that can't look in.** It passes sealed packets between your devices and never has a key to them. It can't read your devices' names, and it can't add a device of its own. If you choose to use a passkey, you do trust the page it gives your browser while that is open. [DESIGN.md](DESIGN.md) says exactly what it does see.

## Status

| | |
|---|---|
| Linux (x86-64, ARM64, ARMv7) | Works, and every push tests it end to end: two NATs, the relay, an exit, leaks, and the packages |
| macOS (Apple silicon, Intel) | The command line works. Every push tests the interface, names, using an exit, being one, and running in the background |
| Windows 10 and 11 (x86-64, ARM64) | Command line only. Every push tests the installer, the service, names and using an exit without leaks, on Windows 11 (ARM64) and Windows Server (x86-64). It can't be an exit for others yet, and WSL 2 and other virtual machines on it can [get around the exit](DESIGN.md#known-limits) |
| iPhone, iPad, and the Mac's menu bar | One app for iOS 17 and macOS 15 or later, in [apple](apple). It isn't in the App Store yet. It signs up and in, shows your devices and uses an exit. Every push tests it in a simulator, and its tunnel has been tested on a Mac, but not on an iPhone or iPad. It can't be an exit, and what else changes an account (its password, two-factor login, passkeys, removing another device) takes the command line |
| Android 8 and later (phones, tablets, foldables) | An app of 3 MB: signing up and in, your devices, names, and using an exit. Every push tests it on emulators with Android 8 and 16, leaks included. It can't be an exit, and what else changes an account (its password, two-factor login, passkeys, removing another device) takes a computer. Logging in takes the password, not a passkey |

Passkeys need a browser and a password manager or security key with WebAuthn's PRF extension. Every push tests them in Chrome with a simulated authenticator. They belong to the server's domain, so they stop working if it moves to another. Give your own server a name that nothing else runs on or below, such as `riftdoor.example.com`: any page there could ask for the same passkeys.

It also has no access rules between your devices, no subnet routing, no HTTPS certificates for names, and no IPv6 inside the network. Nobody outside the project has audited it. On an account from version 0.1, the first removal or password change signs the other devices out, and `riftdoor` lists them and stops until you add `--force`.

## Packages

Whichever you choose, `sudo riftdoor signup` or `login` and then `sudo riftdoor install` are still what puts the device on your network and keeps it there, except on NixOS.

**Homebrew**, on a Mac. The background service has its own copy of the program, so run `sudo riftdoor install` again after an update, and `sudo riftdoor uninstall` before you uninstall the formula.

```sh
brew install backmeupplz/tap/riftdoor
```

**Debian, Ubuntu and Raspberry Pi OS** (not on the ARMv6 of the first Raspberry Pi and Pi Zero):

```sh
sudo install -d /etc/apt/keyrings
sudo curl -fsSL -o /etc/apt/keyrings/riftdoor.asc https://git.borodutch.com/api/packages/backmeupplz/debian/repository.key
echo "deb [signed-by=/etc/apt/keyrings/riftdoor.asc] https://git.borodutch.com/api/packages/backmeupplz/debian riftdoor main" | sudo tee /etc/apt/sources.list.d/riftdoor.list
sudo apt update && sudo apt install riftdoor
```

**Fedora**:

```sh
sudo tee /etc/yum.repos.d/riftdoor.repo <<'REPO'
[riftdoor]
name=Riftdoor
baseurl=https://git.borodutch.com/api/packages/backmeupplz/rpm/riftdoor
repo_gpgcheck=1
gpgcheck=0
gpgkey=https://git.borodutch.com/api/packages/backmeupplz/rpm/repository.key
REPO
sudo dnf install riftdoor
```

**Arch Linux**: `riftdoor-bin` in the AUR. Run `sudo riftdoor uninstall` before you remove it.

**Windows**, with [Scoop](https://scoop.sh). `riftdoor signup` or `login` and `riftdoor install` need a terminal opened as administrator. The background service has its own copy here too: `riftdoor install` again after an update, `riftdoor uninstall` before you uninstall it.

```powershell
scoop bucket add riftdoor https://github.com/backmeupplz/scoop-bucket
scoop install riftdoor/riftdoor
```

**NixOS**: add `github:backmeupplz/riftdoor` to your flake's inputs, its `nixosModules.default` to your modules, and `services.riftdoor.enable = true;`. The service is on from then, and joins once you've run `sudo riftdoor signup` or `login`. The module sets NixOS's reverse path filter to `loose`, which using an exit needs. Run `sudo riftdoor exit off` before you turn the module off.

If you had Riftdoor from the install script before, delete `/usr/local/bin/riftdoor` and run `sudo /usr/bin/riftdoor install`, or that copy keeps running. On a Mac, delete it before you install the formula. On Windows, stay with whichever of the two you began with, since the installer's comes first on the PATH.

An update from apt or dnf restarts Riftdoor by itself if it's running. After one from the AUR, run `sudo riftdoor install` again. Removing any package leaves the device's keys in `/var/lib/riftdoor` (`/var/db/riftdoor` on a Mac, `C:\Program Files\Riftdoor` on Windows, with the service's copy of the program); `sudo riftdoor logout` beforehand deletes the keys and takes the device off your account.

## Run the server

```sh
docker run -d --name riftdoor --restart unless-stopped -v riftdoor:/data \
  -p 127.0.0.1:8080:8080 -p 7433:7433/udp ghcr.io/backmeupplz/riftdoor
```

Put HTTPS in front of port 8080 with a proxy that speaks the post-quantum key exchange X25519MLKEM768, such as Caddy 2.10 or later (`caddy reverse-proxy --from vpn.example.com --to 127.0.0.1:8080`) or nginx with OpenSSL 3.5. Riftdoor refuses a server without it. Open UDP port 7433 to the internet, which devices use to learn their public address. Then add `--server https://vpn.example.com` to `riftdoor signup` and `riftdoor login`.

The first account to sign up is the only one there will ever be, unless you change that:

| Variable | |
|---|---|
| `RIFTDOOR_SIGNUP=open` | Anyone can sign up. Each account is its own network. |
| `RIFTDOOR_TRUST_PROXY=1` | Count login attempts and connections by the address the proxy puts in `X-Forwarded-For`. Set it behind a proxy, and only there. Caddy needs nothing else; in nginx, add `proxy_set_header X-Forwarded-For $remote_addr;`, or clients can put any address there. |
| `RIFTDOOR_SMTP`, `RIFTDOOR_MAIL_FROM` | Confirm that an email address belongs to whoever signs up with it, by mailing a code. Such as `smtps://user:password@smtp.example.com:465` and `riftdoor@example.com`. `smtp://host:25` sends unencrypted, so use it only for a mail server on the same machine. Without them, addresses aren't checked. |
| `RIFTDOOR_ADDR`, `RIFTDOOR_UDP` | Where it listens: `0.0.0.0:8080` and `0.0.0.0:7433`. |
| `RIFTDOOR_PUBLIC_UDP` | The UDP port devices should use, if it's published under another number. |
| `RIFTDOOR_DB` | The SQLite database: `riftdoor.db`, or `/data/riftdoor.db` in the image. |

## Work on it

`cargo test` runs a real server and real devices in one process, without root (as an administrator on Windows). `tests/e2e.sh` takes a Linux binary and runs it in containers behind two NATs, `tests/packages.sh` installs the packages in some, and `tests/e2e.ps1` installs what `packaging/build.sh` made on a Windows machine. `packaging/phone.sh android && android/gradlew -p android assembleDebug` builds the Android app (with a JDK, and Android's SDK and NDK), and `tests/android.py` drives it on an emulator. After `packaging/phone.sh ios apple/build`, open `apple/Riftdoor.xcodeproj` in Xcode for the app, or run `apple/test.sh` to test it in a simulator. `apple/release.sh` signs it, and `apple/test-mac.sh` tests that with its tunnel in a virtual machine. What the stores show is in `fastlane/` and `appstore/`. The website is `docs/`: GitHub Pages serves it as it is, through Cloudflare, and a change has reached everyone after ten minutes. The places in it are modelled in `art/places.py`, `art/build.py` works out their light with Blender, `docs/scene.js` draws them, and `art/pictures.mjs` takes the pictures that browsers without WebGL show instead. The code lives at [git.borodutch.com/backmeupplz/riftdoor](https://git.borodutch.com/backmeupplz/riftdoor), and GitHub has a read-only mirror.

Questions and feedback: support@borodutch.com. The license is MIT.
