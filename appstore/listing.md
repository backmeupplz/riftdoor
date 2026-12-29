# App Store listing (en-US)

The same for the iPhone, iPad and Mac app. `.github/scripts/listings.py` of [raincity](https://git.borodutch.com/backmeupplz/raincity) sends the texts and the screenshots, though not the URLs, and `appstore.py` next to it submits a build that `apple/release.sh upload` has uploaded; both run from this repository's root.

## Name (max 30)
Riftdoor

## Subtitle (max 30)
Private VPN for your devices

## Promotional text (max 170)
Give your phone, computers and servers one private network. Your server at home is nas.rift wherever you are, and nobody in between can read what you say to it.

## Description (max 4000)
Riftdoor joins your iPhone, iPad, Mac, other computers and servers into one private network, wherever each of them is. Every device has a name of its own, so your home server is nas.rift in your browser at work, on the train and in another country.

Devices talk to each other directly where the networks between them allow it. Where they don't, sealed packets go through the server, which has no key to them and can't read your traffic or the names of your devices.

Your Mac and Linux computers can offer to be an exit. Choose one in the app, and while Riftdoor is connected, your internet traffic goes out through it. If the exit goes away, that traffic waits instead of going out in the open.

Everything between your devices is encrypted with WireGuard, and with keys from ML-KEM-768 on top, so that a recording of your traffic stays closed to a future quantum computer too.

On the iPhone and iPad the app has your devices, their addresses and how each is connected, side by side where the screen has room. On the Mac it lives in the menu bar. The connection comes back by itself after a restart, and stays up when you close the app.

Riftdoor Cloud is free. If you'd rather not use it, the same small program is also the server, and the app takes its address when you sign in.

You need an email address, a password and at least one other device to talk to. Computers that aren't Macs run Riftdoor from the command line, on Linux and Windows. Being an exit (not on Windows yet), removing a lost device, changing the password and turning on two-factor login or passkeys are done on the command line too, which is also there for Macs.

Riftdoor has no ads and no trackers. The server keeps your email address and a list of your devices, whose names it can't read, and you can delete your account in the app. We never sell what we know about you or use it for anything but running your network. Riftdoor is new, and nobody outside the project has audited it. It is open source under the MIT license, so anyone can check what it does: https://git.borodutch.com/backmeupplz/riftdoor

Privacy policy: https://riftdoor.com/privacy

## Keywords (max 100)
mesh,network,tunnel,homelab,nas,ssh,remote,access,server,self-hosted,quantum,lan,exit,home,encrypted

## URLs
- Support: https://riftdoor.com/#support
- Marketing: https://riftdoor.com
- Privacy policy: https://riftdoor.com/privacy
