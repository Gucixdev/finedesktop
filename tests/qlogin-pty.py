#!/usr/bin/env python3
# `finedesktop qlogin` on a pseudo terminal, test mode, as a normal user: made-up PAM stack, scratch home and state.
# No real account's password is asked for. Needs a built binary:  python3 -I tests/qlogin-pty.py target/release/finedesktop
import fcntl, getpass, os, pty, select, subprocess, sys, tempfile, termios, time
if len(sys.argv) != 2: sys.exit("usage: qlogin-pty.py BINARY")
binary = os.path.abspath(sys.argv[1])
t = tempfile.mkdtemp(prefix="fd-qlogin-")
for d in ("pam", "ses", "home"): os.mkdir(f"{t}/{d}")
def put(path, text, mode=0o644):
    with open(path, "w") as f: f.write(text)
    os.chmod(path, mode)
put(f"{t}/check", '#!/bin/sh\n[ "$(tr -d "\\000")" = sekret ]\n', 0o755)
put(f"{t}/pam/login", f"auth [success=1 default=ignore] pam_exec.so expose_authtok quiet {t}/check\nauth required pam_deny.so\nauth required pam_permit.so\naccount required pam_permit.so\nsession required pam_permit.so\n")
put(f"{t}/run", f'#!/bin/sh\n{{ env; echo "TTY=$(tty)"; echo "STTY=$(stty -a | tr "\\n" " ")"; echo "ARG=$1"; echo "FD2=$(readlink /proc/$$/fd/2)"; }} > {t}/session.env\n', 0o755)
put(f"{t}/ses/zz.desktop", f"[Desktop Entry]\nName=probe\nExec={t}/run word %U\nType=Application\n")
user = getpass.getuser()
fails = 0
def ok(name, cond, extra=""):
    global fails
    print(("ok   " if cond else "FAIL ") + name + ("" if cond else f"  {extra!r}"[:300]))
    fails += not cond

class Run:
    def __init__(self, *more, split=False):
        self.m, self.s = pty.openpty()
        def ctty(): fcntl.ioctl(0, termios.TIOCSCTTY, 0)
        self.out = b""
        into = os.open(os.ttyname(self.s), os.O_RDONLY | os.O_NOCTTY) if split else self.s
        onto = os.open(os.ttyname(self.s), os.O_WRONLY | os.O_NOCTTY) if split else self.s
        self.p = subprocess.Popen([binary, "qlogin", "--pam-dir", f"{t}/pam", "--sessions", f"{t}/ses", "--state", f"{t}/state/last", "--home", f"{t}/home", *more],
            stdin=into, stdout=onto, stderr=open(f"{t}/stderr", "ab"), start_new_session=True, preexec_fn=ctty,
            env={"PATH": "/usr/bin:/bin", "TERM": "linux", "CANARY": "from-the-caller"})
    def read(self, secs=0.6):
        end, got = time.time() + secs, b""
        while time.time() < end:
            if select.select([self.m], [], [], 0.05)[0]: got += os.read(self.m, 65536)
        self.out += got
        return got.decode(errors="replace")
    def send(self, text, secs=0.6):
        os.write(self.m, text.encode()); return self.read(secs)
    def until(self, marker, secs=20):
        """read until the marker shows up; what is typed before the program waits for it would be thrown away"""
        end, got = time.time() + secs, ""
        while marker not in got and time.time() < end: got += self.read(0.2)
        return got + self.read(0.4)
    def wait(self, secs=6):
        end = time.time() + secs
        while self.p.poll() is None and time.time() < end: self.read(0.1)
        if self.p.poll() is None: self.p.kill(); return "hung"
        return self.p.returncode
    def echo(self): return bool(termios.tcgetattr(self.s)[3] & termios.ECHO)

r = Run(); first = r.until("\x1b[?25h")
ok("the panel comes up with log and pwd", "─ log " in first and "─ pwd " in first, first)
ok("raw: no echo while it waits", not r.echo())
r.send(user + "\r")
os.write(r.m, b"not-it-QZ\r"); bad = r.until("wrong!")
ok("a wrong password: wrong! in red, still running", "\x1b[0;31;40m" in bad and "wrong!" in bad and r.p.poll() is None, bad)
ok("no session was started by it", not os.path.exists(f"{t}/session.env"))
r.send("sekret\r", 0.2); code = r.wait(20)
ok("the right password: the session runs and the greeter ends with it, exit 0", code == 0 and os.path.exists(f"{t}/session.env"), (code, open(f"{t}/stderr").read()))
ok("nothing typed as a password reaches the screen", b"sekret" not in r.out and b"not-it-QZ" not in r.out)
if os.path.exists(f"{t}/session.env"):
    env = dict(l.split("=", 1) for l in open(f"{t}/session.env").read().splitlines() if "=" in l)
    ok("session environment", env.get("USER") == user and env.get("LOGNAME") == user and env.get("HOME") == f"{t}/home" and env.get("XDG_SESSION_TYPE") == "wayland" and env.get("XDG_SESSION_CLASS") == "user" and env.get("XDG_SESSION_DESKTOP") == "probe" and env.get("TERM") == "linux", {k: env[k] for k in env if k.startswith("XDG")})
    ok("the caller's environment does not leak in", "CANARY" not in env)
    ok("the session has the terminal, with echo and line mode back", env.get("TTY", "").startswith("/dev/pts/") and " icanon " in env.get("STTY", "") and " echo " in env.get("STTY", ""), env.get("STTY"))
    ok("the Exec line without %U", env.get("ARG") == "word")
    ok("the session's errors and prompts go to its terminal, not to where the greeter logs", env.get("FD2", "").startswith("/dev/pts/"), env.get("FD2"))
ok("last user and session are kept", os.path.exists(f"{t}/state/last") and open(f"{t}/state/last").read() == f"{user}\nprobe\n")
ok("terminal settings as found", r.echo())

r = Run(); first = r.until("\x1b[?25h")
ok("the next run knows the name", user in first, first)
r.send("\x13", 0.3)
os.write(r.m, b"sekret\r"); ask = r.until("ses ")
ok("Ctrl+S: the picker lists probe and shell", "─ ses " in ask and " probe " in ask and " shell " in ask and "\x1b[0;30;42m probe " in ask, ask)
down = r.send("\x1b[B", 0.4)
ok("Down moves to shell", "\x1b[0;30;42m shell " in down, down)
r.send("\r", 4)
r.send(f'{{ echo "$0"; echo "$XDG_SESSION_TYPE"; echo "${{XDG_SESSION_DESKTOP:-none}}"; pwd; }} > {t}/shell.out; exit\r', 0.5); code = r.wait(20)
got = open(f"{t}/shell.out").read().splitlines() if os.path.exists(f"{t}/shell.out") else []
ok("the shell session is a login shell in the home folder, type tty", code == 0 and len(got) == 4 and got[0].startswith("-") and got[1:] == ["tty", "none", f"{t}/home"], (code, got))
ok("and is remembered", os.path.exists(f"{t}/state/last") and open(f"{t}/state/last").read() == f"{user}\nshell\n")

# stdin read-only and stdout write-only, as two shell redirections give them: the session must still be seen
put(f"{t}/ses/aa.desktop", f"[Desktop Entry]\nName=talk\nExec={t}/talk\n")
put(f"{t}/talk", "#!/bin/sh\necho SESSION-SAYS-OUT\necho SESSION-SAYS-ERR >&2\n", 0o755)
put(f"{t}/state/last", f"{user}\ntalk\n")
r = Run(split=True); r.until("\x1b[?25h")
r.send("sekret\r", 0.2); code = r.wait(20); r.read(0.5)
ok("with a one-way stdin the session's output is still seen", b"SESSION-SAYS-OUT" in r.out, (code, r.out[-200:]))
ok("and so are its errors", b"SESSION-SAYS-ERR" in r.out, (code, r.out[-200:]))
put(f"{t}/state/last", f"{user}\nshell\n")

r = Run(); r.until("\x1b[?25h")
r.send("\x04", 0.2)
ok("Ctrl+D with a name filled in does not leave", r.p.poll() is None)
r.send("\x03", 0.2); r.send("\x04", 0.2); code = r.wait(20)
ok("Ctrl+C then Ctrl+D leaves, terminal restored", code == 0 and r.echo(), code)

def refuse(args, **kw):
    p = subprocess.run([binary, "qlogin", *args], capture_output=True, text=True, timeout=10, **kw); return p.returncode, p.stderr
c, e = refuse([]); ok("without root and without test mode: refused", c == 1 and "root" in e, (c, e))
c, e = refuse(["--home", t]); ok("test-only words need --pam-dir", c == 1 and "test mode" in e, (c, e))
c, e = refuse(["--pam-dir", f"{t}/pam"], stdin=subprocess.DEVNULL); ok("no terminal: refused", c == 1 and "terminal" in e, (c, e))
link = f"{t}/finedesktop-qlogin"; os.symlink(os.path.abspath(binary), link)
p = subprocess.run([link, "--help"], capture_output=True, text=True, timeout=10)
ok("under the name finedesktop-qlogin it is the console login", p.returncode == 0 and "login on a text console" in p.stdout, (p.returncode, p.stdout, p.stderr))
print(f"{fails} failed  ({t})")
sys.exit(1 if fails else 0)
