#!/usr/bin/env python3
"""The real app on an emulator or a phone, driven through its screens: signing up with a mailed code, the system's permission, names, an exit
without leaks, another window size, logging out, logging in with a two-factor code, and deleting the account.

  tests/android.py path/to/linux/riftdoor path/to/riftdoor.apk [folder for screenshots]

Needs Docker, and adb with one device (or ANDROID_SERIAL). The server and another device, "nas", are in the container
rdapp-server, and rdapp-web is a machine that only nas can reach. The app is removed from the device first, if it's there.
"""
import base64, hmac, os, re, struct, subprocess, sys, time
import xml.etree.ElementTree as ET

LINUX, APK = (os.path.abspath(p) for p in sys.argv[1:3])
SHOTS = sys.argv[3] if len(sys.argv) > 3 else None
APP, EMAIL, PASSWORD, SERVER = "com.riftdoor", "me@example.com", "correct-horse-battery", "http://127.0.0.1:8080"
MAIL_SERVER = r"""
import socketserver
class Mail(socketserver.StreamRequestHandler):
    def handle(self):
        self.wfile.write(b"220 hello\r\n")
        for line in self.rfile:
            if line == b"DATA\r\n":
                self.wfile.write(b"354 go on\r\n")
                with open("/mail", "wb") as f:
                    while (line := self.rfile.readline()) not in (b".\r\n", b""):
                        f.write(line)
            self.wfile.write(b"250 ok\r\n")
socketserver.TCPServer(("127.0.0.1", 2525), Mail).serve_forever()
"""


def run(*args, check=True, **more):
    r = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=120, **more)
    if check and r.returncode:
        raise RuntimeError(f"{' '.join(args)}: {r.stdout}")
    return r.stdout


def adb(*args, **more):
    return run("adb", *args, **more)


def works(command):
    """Whether something works on the phone, outside the app: in a shell, which is in the tunnel like any other app."""
    return adb("shell", f"{command} >/dev/null 2>&1 && echo yes", check=False).strip() == "yes"


def box(command, check=True, **more):
    return run("docker", "exec", "-i", "rdapp-server", "sh", "-c", command, check=check, **more)


def until(what, f, seconds=30):
    end = time.time() + seconds
    while True:
        r = f()
        if r:
            print("ok:", what, flush=True)
            return r
        if time.time() > end:
            shot("failed")
            print(*texts(), sep="\n  ")
            print(adb("logcat", "-d", "-t", "60", "Riftdoor:V", "AndroidRuntime:E", "DEBUG:V", "libc:F", "*:S", check=False))
            raise SystemExit(f"FAILED: {what}")
        time.sleep(1)


def nodes():
    out = adb("exec-out", "uiautomator dump /dev/tty", check=False)
    try:
        return [n.attrib for n in ET.fromstring(out[out.index("<?xml"):out.rindex(">") + 1]).iter("node")]
    except (ValueError, ET.ParseError):
        return []  # it was moving


def texts():
    return [n.get("text") for n in nodes() if n.get("text")]


def find(text=None, id=None, last=False, kind=""):
    found = [n for n in nodes() if n.get("class").endswith(kind) and ((text and re.fullmatch(text, n.get("text"), re.S)) or (id and n.get("resource-id") == f"{APP}:id/{id}"))]
    return found[-1 if last else 0] if found else None


def seen(pattern):
    return lambda: find(pattern)


def reach(text=None, id=None, last=False, kind="", scroll=8):
    """Where it is on the screen, scrolling down to it if need be."""
    for i in range(scroll):
        n = find(text, id, last, kind)
        if n is not None:
            a, b, c, d = map(int, re.findall(r"\d+", n.get("bounds")))
            if d - b > 20:
                return (a + c) // 2, (b + d) // 2
        if i:
            w, h = map(int, re.findall(r"\d+", adb("shell", "wm size").splitlines()[-1]))
            adb("shell", f"input swipe {w * 3 // 4} {h * 2 // 3} {w * 3 // 4} {h // 3} 300")
        time.sleep(1)
    shot("failed")
    raise SystemExit(f"FAILED: there is no {text or id}, but {texts()}")


def tap(*args, **more):
    x, y = reach(*args, **more)
    adb("shell", f"input tap {x} {y}")
    time.sleep(0.5)


def fill(id, text):
    tap(id=id)
    while (find(id=id) or {}).get("focused") != "true":
        time.sleep(0.5)  # or it would go to the field before
    for _ in range(5):  # a slow emulator loses some of it
        adb("shell", f"input keyevent 123 {'67 ' * 40}; input text '{text}'")  # over what is there
        time.sleep(0.5)
        if len((find(id=id) or {}).get("text", "")) == len(text):  # a password is all dots
            break
    if "mInputShown=true" in adb("shell", "dumpsys input_method"):
        adb("shell", "input keyevent 4")  # the keyboard hides the rest
        time.sleep(0.5)


def shot(name):
    if SHOTS:
        os.makedirs(SHOTS, exist_ok=True)
        with open(f"{SHOTS}/{name}.png", "wb") as f:
            f.write(subprocess.run(["adb", "exec-out", "screencap", "-p"], stdout=subprocess.PIPE, timeout=60).stdout)


def totp(key):
    h = hmac.digest(base64.b32decode(key), struct.pack(">Q", int(time.time()) // 30), "sha1")
    return f"{(struct.unpack_from('>I', h, h[-1] & 15)[0] & 0x7FFFFFFF) % 1000000:06}"


def allow():
    until("Android asks for its permission", seen("OK"), 30)
    tap("OK")


def clean():
    run("docker", "rm", "-f", "rdapp-server", "rdapp-web", check=False)
    run("docker", "network", "rm", "rdapp-net", check=False)


def main():
    image = "alpine:3.23"
    # Not a bridge, since the machine that runs this, and so the emulator, could reach that.
    run("docker", "network", "create", "--driver", "macvlan", "--internal", "--subnet", "198.51.100.0/24", "rdapp-net")
    run("docker", "run", "-d", "--name", "rdapp-web", "--network", "rdapp-net", "--ip", "198.51.100.80", image,
        "sh", "-c", "while true; do echo hello | nc -l -p 80; done")
    run("docker", "run", "-d", "--name", "rdapp-server", "-p", "127.0.0.1::8080", "--cap-add", "NET_ADMIN",
        "--device", "/dev/net/tun", "--sysctl", "net.ipv4.ip_forward=1", "-v", f"{LINUX}:/usr/local/bin/riftdoor:ro", image, "sleep", "3600")
    run("docker", "network", "connect", "rdapp-net", "rdapp-server")
    box("apk add --no-cache iptables iproute2 python3")
    run("docker", "exec", "-d", "rdapp-server", "python3", "-c", MAIL_SERVER)
    run("docker", "exec", "-d", "-e", "RIFTDOOR_SMTP=smtp://127.0.0.1:2525", "-e", "RIFTDOOR_MAIL_FROM=door@example.com", "rdapp-server",
        "sh", "-c", "cd /tmp && riftdoor serve >/server 2>&1")
    port = run("docker", "port", "rdapp-server", "8080").strip().rsplit(":", 1)[1]
    adb("uninstall", APP, check=False)
    adb("install", APK)
    adb("reverse", "tcp:8080", f"tcp:{port}")
    beyond = "echo | toybox nc -w 3 198.51.100.80 80 | grep hello"  # what only nas can reach
    here = f"echo | toybox nc -w 3 10.0.2.2 {port}"  # the machine the emulator runs on, straight from its network
    until("the phone is online", lambda: works(here), 60)

    def start():
        adb("shell", f"am start -W -n {APP}/.MainActivity")

    start()
    until("the app opens", seen("Log in"))
    assert find("Send feedback…") is not None
    shot("log-in")
    tap("Create an account")
    fill("email", EMAIL)
    fill("password", PASSWORD)
    fill("again", PASSWORD + "x")
    fill("name", "phone")
    tap("Use my own server")
    fill("server", SERVER)
    tap(id="submit")
    until("two different passwords are refused", seen(".*aren’t the same.*"))
    reach("Privacy policy")
    fill("again", PASSWORD)
    old = adb("shell", "wm size").split()[2]
    adb("shell", "wm size 2000x1600; wm density 320")
    until("what was typed survives a larger window", lambda: (n := find(id="email")) is not None and n.get("text") == EMAIL)
    shot("sign-up-wide")
    adb("shell", "wm size reset; wm density reset")
    until(f"and going back to {old}", lambda: (n := find(id="email")) is not None and n.get("text") == EMAIL)
    tap(id="submit")
    until("it asks for the code from the mail", lambda: find(id="code") is not None)
    shot("mailed")
    adb("shell", "input keyevent 3")
    until("Android can end the app", lambda: not adb("shell", f"am kill --user 0 {APP}; sleep 1; pidof {APP}", check=False).strip())
    start()
    until("and still does if Android ended the app meanwhile", lambda: find(id="code") is not None and find(EMAIL) is not None)
    fill("password", PASSWORD)
    fill("again", PASSWORD)
    fill("code", "123456789abc")
    tap(id="submit")
    until("a wrong one is refused", seen("That code is wrong.*"))
    fill("code", re.search("code is ([0-9a-f]{12})", box("cat /mail"))[1])
    tap(id="submit")
    allow()

    def on():
        if find("Allow"):
            tap("Allow")  # its notifications
        return find("Your network is open")

    until("signed up, and the tunnel is on", on)
    assert find("Send feedback…") is not None

    box(f"echo {PASSWORD} | riftdoor login {EMAIL} --server {SERVER} --name nas && riftdoor offer-exit on")
    nas = lambda: run("docker", "exec", "-d", "rdapp-server", "sh", "-c", "riftdoor up >/nas 2>&1")
    nas()
    until("the phone's list has the new device", seen("nas"))
    until("other apps reach it by name", lambda: works("ping -c1 -W2 nas.rift"))
    until("it reaches the phone by name", lambda: "1 packets received" in box("ping -c1 -W2 phone.rift", check=False))
    assert works(here), "without an exit, the internet isn't the tunnel's"
    assert not works(beyond)
    shot("network")

    tap("nas", kind="RadioButton")
    until("internet traffic goes through the exit", lambda: works(beyond))
    shot("exit")
    box("pkill -f 'riftdoor up'")
    until("the app says that the exit is away", seen("Internet traffic waits, since nas is away.*"), 100)
    assert not works(here), "traffic went out in the open when the exit died"
    print("ok: and traffic waits")
    shot("exit-away")
    adb("shell", f"am crash {APP}", check=False)
    time.sleep(3)
    if find("Open app again"):
        tap("Open app again")  # Android 8 asks
    start()
    until("the tunnel comes back after a crash", seen("Your network is open"), 90)
    assert not works(here), "traffic goes out in the open after a crash"
    nas()
    until("and the exit with it", lambda: works(beyond), 60)
    tap("Goes out directly")
    until("and it can be turned off", lambda: works(here))

    tap("Log out")
    tap("LOG OUT|Log out", last=True)
    until("logged out", seen("Create an account"))
    assert not works("ping -c1 -W2 nas.rift")

    with subprocess.Popen(["docker", "exec", "-i", "rdapp-server", "riftdoor", "2fa", "on"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as p:
        p.stdin.write(PASSWORD + "\n")
        p.stdin.flush()
        for l in p.stdout:
            if m := re.fullmatch(r"\s+([A-Z2-7]{32})\s*", l):
                break
        key = m[1]
        p.stdin.write(totp(key) + "\n")
        p.stdin.close()
        assert "is on" in p.stdout.read()
    fill("email", EMAIL)
    fill("password", PASSWORD)
    fill("name", "phone")
    if not find(id="server"):
        tap("Use my own server")
    fill("server", SERVER)
    tap(id="submit")
    until("it asks for the two-factor code", lambda: find(id="code") is not None)
    time.sleep(31 - time.time() % 30)  # each code works once
    fill("code", totp(key))
    tap(id="submit")
    until("logged in with it", seen("Your network is open"))
    tap("Turn off")
    until("turned off", seen("The door is closed"))
    tap("Turn on")

    # The exit leaves the network with the account, and must not take the server's answer or the phone's internet along.
    tap("nas", kind="RadioButton")
    until("internet traffic goes through the exit again", lambda: works(beyond), 60)
    tap("Delete account")
    fill("password", PASSWORD)
    tap("DELETE ACCOUNT|Delete account", last=True, kind="Button")
    until("deleting the account takes the two-factor code too", lambda: find(id="code") is not None)
    time.sleep(31 - time.time() % 30)
    fill("code", totp(key))
    shot("delete")
    tap("DELETE ACCOUNT|Delete account", last=True, kind="Button")
    until("the account is deleted while an exit is in use", seen("Create an account"))
    until("which no longer holds traffic back", lambda: works(here))
    assert "Riftdoor stopped" not in adb("shell", "dumpsys notification --noredact"), "it says that it stopped by itself"
    assert "wrong email or password" in box(f"riftdoor logout; echo {PASSWORD} | riftdoor login {EMAIL} --server {SERVER} --name nas", check=False), "the account is still there"
    print("all passed")


clean()
try:
    main()
finally:
    if not os.environ.get("KEEP"):
        clean()
