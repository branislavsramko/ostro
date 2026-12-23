"""Skúšobný FTP server iba na 127.0.0.1. Iba na testy správcu súborov, k ničomu inému ho nepoužívať.

python ftp_server.py PRIEČINOK MENO HESLO PRIEČINOK_S_CERTIFIKÁTOM [voľby]     vypíše port, na ktorom počúva

voľby: port=N       inak si port vyberie sám
       plain        nevie šifrovať
       implicit     šifrované od prvého bajtu (ftps://)
       old          bez MLSD, MFMT a EPSV, zoznam ako z ls -l
       dos          to isté, zoznam ako server vo Windows
       cut          dátové spojenie skončí bez ohlásenia, ako keď ho niekto odreže
       reuse        dátové spojenie musí nadviazať na šifrovanie príkazov, ako to chce vsftpd
"""
import hmac, os, shutil, socket, ssl, subprocess, sys, threading, time

ROOT, USER, PASSWORD, CERT = sys.argv[1:5]
OPT = set(sys.argv[5:])
PORT = next((int(o[5:]) for o in OPT if o.startswith("port=")), 0)
OLD = bool(OPT & {"old", "dos"})


def context():
    crt, key = os.path.join(CERT, "server.crt"), os.path.join(CERT, "server.key")
    if not os.path.exists(crt):
        subprocess.run([r"C:\Program Files\Git\mingw64\bin\openssl.exe", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                        "-days", "30", "-subj", "/CN=skuska.test", "-keyout", key, "-out", crt],
                       check=True, stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    c.load_cert_chain(crt, key)
    return c


def is_link(p):
    return os.path.islink(p) or os.path.isjunction(p)


def stamp(t):
    return time.strftime("%Y%m%d%H%M%S", time.gmtime(t))


class Conn:
    def __init__(self, sock, tls):
        self.c, self.tls = sock, tls
        self.secure = self.private = self.logged = False
        self.cwd, self.user, self.renaming, self.listener = "/", "", None, None

    def say(self, text):
        self.c.sendall(text.encode("utf8", "surrogateescape") + b"\r\n")

    def path(self, arg):
        """Cesta od koreňa a skutočný súbor. Z priečinka so skúškou sa vyjsť nedá."""
        out = []
        for n in (arg if arg.startswith("/") else self.cwd + "/" + arg).split("/"):
            if n == "..":
                out = out[:-1]
            elif n not in ("", "."):
                out.append(n)
        # Znaky, ktoré Windows v názve nemá, sa ukladajú rovnako ako v Ostre a vo WSL.
        disk = ["".join(chr(0xF000 + ord(c)) if c in '\\:*?"<>|' else c for c in n) for n in out]
        return "/" + "/".join(out), os.path.join(ROOT, *disk)

    def name(self, n):
        return "".join(chr(ord(c) - 0xF000) if 0xF000 < ord(c) < 0xF080 else c for c in n)

    def facts(self, real, name):
        s = os.lstat(real)
        kind = "OS.unix=slink:/x" if is_link(real) else "dir" if os.path.isdir(real) else "file"
        return f"type={kind};size={s.st_size};modify={stamp(s.st_mtime)}; {name}"

    def row(self, real, name):
        s = os.lstat(real)
        link, folder = is_link(real), os.path.isdir(real)
        t = time.gmtime(s.st_mtime)
        if "dos" in OPT:
            return time.strftime("%m-%d-%y  %I:%M%p", t) + ("       <DIR>          " if folder else f"{s.st_size:21} ") + name
        month = "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec".split()[t.tm_mon - 1]
        when = f"{t.tm_hour:02}:{t.tm_min:02}" if time.time() - s.st_mtime < 150 * 86400 else f"{t.tm_year:5}"
        return f"{'l' if link else 'd' if folder else '-'}rwxr-xr-x 1 ja users {s.st_size:9} {month} {t.tm_mday:2} {when} {name}" + (" -> /x" if link else "")

    def data(self, work):
        self.say("150 Ide to")
        self.listener.settimeout(10)
        d, _ = self.listener.accept()
        self.listener.close()
        try:
            if self.private:
                d = self.tls.wrap_socket(d, server_side=True)
                if "reuse" in OPT and not d.session_reused:
                    return self.say("425 Sifrovanie musi nadviazat na prikazy")
            work(d)
            if self.private and "cut" in OPT:
                d.shutdown(socket.SHUT_RDWR)
            elif self.private:
                try:
                    d.unwrap()
                except (OSError, ValueError):
                    pass
            self.say("226 Hotovo")
        except OSError as e:
            self.say(f"426 {type(e).__name__}")
        finally:
            d.close()

    def listing(self, real, row):
        rows = []
        for n in os.listdir(real):
            rows.append(row(os.path.join(real, n), self.name(n)) + "\r\n")
        self.data(lambda d: d.sendall("".join(rows).encode("utf8", "surrogateescape")))

    def run(self):
        if "implicit" in OPT:
            self.c, self.secure = self.tls.wrap_socket(self.c, server_side=True), True
        self.say("220-Skusobny server\r\n 220 toto este nie je koniec\r\n220 Vitaj")
        buf = b""
        while True:
            while b"\n" not in buf:
                x = self.c.recv(4096)
                if not x:
                    return
                buf += x
            line, buf = buf.split(b"\n", 1)
            verb, _, arg = line.rstrip(b"\r").decode("utf8", "surrogateescape").partition(" ")
            verb = verb.upper()
            print(verb, "" if verb == "PASS" else arg.encode("unicode_escape").decode(), flush=True)
            try:
                if self.command(verb, arg) is False:
                    return
            except FileExistsError:
                self.say("550 File exists")
            except OSError as e:
                self.say(f"550 {type(e).__name__}")

    def command(self, verb, arg):
        if verb == "AUTH":
            if "plain" in OPT:
                return self.say("502 Neviem")
            self.say("234 Podme")
            self.c, self.secure = self.tls.wrap_socket(self.c, server_side=True), True
        elif verb == "USER":
            self.user = arg
            self.say("331 Heslo")
        elif verb == "PASS":
            good = hmac.compare_digest((self.user + "\n" + arg).encode(), (USER + "\n" + PASSWORD).encode())
            self.logged = good
            self.say("230 Vitaj" if good else "530 Zle heslo")
            return good
        elif verb == "QUIT":
            self.say("221 Ahoj")
            return False
        elif not self.logged:
            self.say("530 Najprv sa prihlas")
        elif verb == "FEAT":
            self.say("211-Viem\r\n UTF8" + ("" if OLD else "\r\n MLST type*;size*;modify*;\r\n MFMT\r\n EPSV") + "\r\n211 Koniec")
        elif verb in ("OPTS", "NOOP", "TYPE", "PBSZ"):
            self.say("200 Ok")
        elif verb == "PROT":
            self.private = arg == "P" and self.secure
            self.say("200 Ok")
        elif verb == "PWD":
            self.say(f'257 "{self.cwd}" je tu')
        elif verb == "CWD":
            at, real = self.path(arg)
            if not os.path.isdir(real):
                raise FileNotFoundError
            self.cwd = at
            self.say("250 Ok")
        elif verb in ("EPSV", "PASV"):
            if OLD and verb == "EPSV":
                return self.say("500 Neviem")
            self.listener = socket.create_server(("127.0.0.1", 0))
            p = self.listener.getsockname()[1]
            # Adresa je naschvál cudzia, klient ju nesmie použiť.
            self.say(f"229 Ok (|||{p}|)" if verb == "EPSV" else f"227 Ok (192,0,2,1,{p // 256},{p % 256})")
        elif verb == "MLSD" and not OLD:
            at, real = self.path(arg)
            self.listing(real, self.facts)
        elif verb == "MLST" and not OLD:
            at, real = self.path(arg)
            self.say(f"250-Je to\r\n {self.facts(real, at)}\r\n250 Koniec")
        elif verb == "LIST":
            self.listing(self.path(self.cwd)[1], self.row)
        elif verb == "SIZE":
            real = self.path(arg)[1]
            if not os.path.isfile(real):
                raise FileNotFoundError
            self.say(f"213 {os.path.getsize(real)}")
        elif verb == "RETR":
            with open(self.path(arg)[1], "rb") as f:
                self.data(lambda d: [d.sendall(b) for b in iter(lambda: f.read(1 << 18), b"")])
        elif verb == "STOR":
            with open(self.path(arg)[1], "wb") as f:
                self.data(lambda d: shutil.copyfileobj(d.makefile("rb"), f, 1 << 18))
        elif verb == "MFMT" and not OLD:
            import calendar
            when, _, name = arg.partition(" ")
            t = calendar.timegm(time.strptime(when, "%Y%m%d%H%M%S"))
            os.utime(self.path(name)[1], (t, t))
            self.say("213 Ok")
        elif verb == "MKD":
            os.mkdir(self.path(arg)[1])
            self.say("257 Ok")
        elif verb == "RMD":
            os.rmdir(self.path(arg)[1])
            self.say("250 Ok")
        elif verb == "DELE":
            real = self.path(arg)[1]
            os.rmdir(real) if is_link(real) and os.path.isdir(real) else os.remove(real)
            self.say("250 Ok")
        elif verb == "RNFR":
            self.renaming = self.path(arg)[1]
            os.lstat(self.renaming)
            self.say("350 Kam")
        elif verb == "RNTO":
            # Ako server vo Windows cez existujúci nepremenuje, inak prepíše potichu.
            (os.rename if "dos" in OPT else os.replace)(self.renaming, self.path(arg)[1])
            self.say("250 Ok")
        else:
            self.say("502 Neviem")


def main():
    tls = context()
    l = socket.create_server(("127.0.0.1", PORT))
    print(l.getsockname()[1], flush=True)

    def one(c):
        k = Conn(c, tls)
        try:
            k.run()
        except (OSError, ValueError) as e:
            print("KONIEC", type(e).__name__, e, flush=True)
        finally:
            k.c.close()

    while True:
        threading.Thread(target=one, args=(l.accept()[0],), daemon=True).start()


main()
