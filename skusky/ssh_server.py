"""Skúšobný SSH server iba na 127.0.0.1: heslo a podsystém sftp cez sftp-server.exe z Gitu.
Iba na testy správcu súborov. Nie je bezpečný, k ničomu inému ho nepoužívať.

python ssh_server.py PRIEČINOK_S_KĽÚČOM MENO HESLO [port]     vypíše port, na ktorom počúva
"""
import ctypes, hashlib, hmac, os, socket, struct, subprocess, sys, threading

SFTP = r"C:\Program Files\Git\usr\lib\ssh\sftp-server.exe"
P = int(
    "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DD"
    "EF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED"
    "EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F"
    "83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3B"
    "E39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6955817183995497CEA956AE515D2261898FA0510"
    "15728E5A8AACAA68FFFFFFFFFFFFFFFF", 16)

s = lambda b: struct.pack(">I", len(b)) + b
mpint = lambda n: s(n.to_bytes(n.bit_length() // 8 + 1, "big") if n else b"")


def take(b, at):
    n = struct.unpack_from(">I", b, at)[0]
    return b[at + 4:at + 4 + n], at + 4 + n


# --- AES cez Windows ---
B = ctypes.WinDLL("bcrypt")
B.BCryptGenerateSymmetricKey.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p, ctypes.c_ulong, ctypes.c_ulong]
B.BCryptEncrypt.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_ulong, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p, ctypes.c_ulong, ctypes.c_void_p, ctypes.c_ulong]
ECB = 0x1B1  # BCRYPT_AES_ECB_ALG_HANDLE


class Ctr:
    def __init__(self, key, iv):
        self.k, self.n, self.left = ctypes.c_void_p(), int.from_bytes(iv, "big"), b""
        assert B.BCryptGenerateSymmetricKey(ECB, ctypes.byref(self.k), None, 0, key, len(key), 0) == 0

    def __call__(self, data):
        need = (len(data) - len(self.left) + 15) // 16
        if need > 0:
            blocks = b"".join(((self.n + i) % 2**128).to_bytes(16, "big") for i in range(need))
            self.n += need
            out, got = ctypes.create_string_buffer(len(blocks)), ctypes.c_ulong()
            assert B.BCryptEncrypt(self.k, blocks, len(blocks), None, None, 0, out, len(blocks), ctypes.byref(got), 0) == 0
            self.left += out.raw
        pad, self.left = self.left[:len(data)], self.left[len(data):]
        return (int.from_bytes(data, "big") ^ int.from_bytes(pad, "big")).to_bytes(len(data), "big")


# --- Kľúč servera (RSA vo formáte PEM) ---
def der(b, at=0):
    n, at = b[at + 1], at + 2
    if n & 0x80:
        c = n & 0x7F
        n, at = int.from_bytes(b[at:at + c], "big"), at + c
    return b[at:at + n], at + n


def host_key(folder):
    import base64
    f = os.path.join(folder, "server.pem")
    if not os.path.exists(f):
        subprocess.run([r"C:\Windows\System32\OpenSSH\ssh-keygen.exe", "-q", "-t", "rsa", "-b", "2048", "-m", "PEM", "-N", "", "-f", f], check=True, stdin=subprocess.DEVNULL)
    raw = base64.b64decode("".join(l for l in open(f) if not l.startswith("-")))
    seq, nums, at = der(raw)[0], [], 0
    while at < len(seq):
        v, at = der(seq, at)
        nums.append(int.from_bytes(v, "big"))
    return nums[1], nums[2], nums[3]


class Conn:
    def __init__(self, sock, key, user, password):
        self.c, self.key, self.user, self.password = sock, key, user, password
        self.enc = self.dec = None
        self.out_n = self.in_n = 0
        self.lock = threading.Lock()
        self.window = threading.Condition()

    def exact(self, n):
        b = b""
        while len(b) < n:
            x = self.c.recv(n - len(b))
            if not x:
                raise EOFError
            b += x
        return b

    def send(self, p):
        with self.lock:
            size = 16 if self.enc else 8
            pad = size - (len(p) + 5) % size
            pad += size if pad < 4 else 0
            b = struct.pack(">IB", len(p) + pad + 1, pad) + p + os.urandom(pad)
            mac = b""
            if self.enc:
                mac = hmac.new(self.mac_out, struct.pack(">I", self.out_n) + b, "sha256").digest()
                b = self.enc(b)
            self.out_n += 1
            self.c.sendall(b + mac)

    def recv(self):
        while True:
            head = self.exact(16 if self.dec else 5)
            if self.dec:
                head = self.dec(head)
            n = struct.unpack(">I", head[:4])[0]
            rest = self.exact(n + 4 - len(head))
            b = head + (self.dec(rest) if self.dec else rest)
            if self.dec:
                mac = hmac.new(self.mac_in, struct.pack(">I", self.in_n) + b, "sha256").digest()
                assert hmac.compare_digest(mac, self.exact(32))
            self.in_n += 1
            p = b[5:len(b) - b[4]]
            if p[0] not in (2, 3, 4):
                return p

    def kex(self, theirs=None):
        lists = [b"diffie-hellman-group14-sha256", b"rsa-sha2-256"] + [b"aes128-ctr"] * 2 + [b"hmac-sha2-256"] * 2 + [b"none"] * 2 + [b""] * 2
        mine = b"\x14" + os.urandom(16) + b"".join(map(s, lists)) + b"\0" * 5
        self.send(mine)
        theirs = theirs or self.recv()
        e = int.from_bytes(take(self.recv(), 1)[0], "big")
        n, ex, d = self.key
        y = int.from_bytes(os.urandom(32), "big")
        f, k = pow(2, y, P), mpint(pow(e, y, P))
        pub = s(b"ssh-rsa") + mpint(ex) + mpint(n)
        h = hashlib.sha256(s(self.v_c) + s(self.v_s) + s(theirs) + s(mine) + s(pub) + mpint(e) + mpint(f) + k).digest()
        self.sid = getattr(self, "sid", h)
        info = bytes.fromhex("3031300d060960864801650304020105000420") + hashlib.sha256(h).digest()
        size = (n.bit_length() + 7) // 8
        sig = pow(int.from_bytes(b"\0\1" + b"\xff" * (size - len(info) - 3) + b"\0" + info, "big"), d, n)
        self.send(b"\x1f" + s(pub) + mpint(f) + s(s(b"rsa-sha2-256") + s(sig.to_bytes(size, "big"))))
        self.send(b"\x15")
        key = lambda c, size: hashlib.sha256(k + h + c + self.sid).digest()[:size]
        self.enc, self.mac_out = Ctr(key(b"D", 16), key(b"B", 16)), key(b"F", 32)
        assert self.recv() == b"\x15"
        self.dec, self.mac_in = Ctr(key(b"C", 16), key(b"A", 16)), key(b"E", 32)

    def run(self):
        self.v_s = b"SSH-2.0-OstroSkuska"
        self.c.sendall(self.v_s + b"\r\n")
        line = b""
        while not line.endswith(b"\n"):
            line += self.exact(1)
        self.v_c = line.strip()
        self.kex()
        assert self.recv()[0] == 5
        self.send(b"\x06" + s(b"ssh-userauth"))
        while True:
            p = self.recv()
            user, at = take(p, 1)
            _, at = take(p, at)
            how, at = take(p, at)
            if how == b"password":
                given = take(p, at + 1)[0]
                print("HESLO", user.decode(), "ok" if given == self.password else "zle", flush=True)
                if user == self.user and hmac.compare_digest(given, self.password):
                    break
            self.send(b"\x33" + s(b"password") + b"\0")
        self.send(b"\x34")
        proc = None
        while True:
            p = self.recv()
            kind = p[0]
            if kind == 0x14:
                self.kex(p)
            elif kind == 80:
                if p[1 + 4 + struct.unpack_from(">I", p, 1)[0]]:
                    self.send(b"\x52")
            elif kind == 90:
                name, at = take(p, 1)
                self.peer, self.room, self.most = struct.unpack_from(">III", p, at)
                self.send(struct.pack(">BIIII", 91, self.peer, 0, 1 << 30, 32768))
            elif kind == 98:
                what, at = take(p, 5)
                ok = what == b"subsystem" and take(p, at + 1)[0] == b"sftp"
                if ok:
                    proc = subprocess.Popen([SFTP], cwd=os.environ.get("SKUSKA_DOMOV"), stdin=subprocess.PIPE, stdout=subprocess.PIPE)
                    threading.Thread(target=self.pump, args=(proc,), daemon=True).start()
                if p[at]:
                    self.send(struct.pack(">BI", 99 if ok else 100, self.peer))
            elif kind == 93:
                with self.window:
                    self.room += struct.unpack_from(">I", p, 5)[0]
                    self.window.notify()
            elif kind == 94:
                d = take(p, 5)[0]
                proc.stdin.write(d)
                proc.stdin.flush()
                self.send(struct.pack(">BII", 93, self.peer, len(d)))
            elif kind == 96 and proc:
                proc.stdin.close()
            elif kind in (1, 97):
                return proc and proc.kill()

    def pump(self, proc):
        while d := proc.stdout.read1(32000):
            while d:
                with self.window:
                    while self.room == 0:
                        self.window.wait()
                    n = min(self.room, self.most, len(d))
                    self.room -= n
                self.send(struct.pack(">BI", 94, self.peer) + s(d[:n]))
                d = d[n:]
        self.send(struct.pack(">BI", 97, self.peer))


def main():
    folder, user, password = sys.argv[1:4]
    l = socket.create_server(("127.0.0.1", int(sys.argv[4]) if len(sys.argv) > 4 else 0))
    key = host_key(folder)
    print(l.getsockname()[1], flush=True)

    def one(c):
        try:
            c.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            Conn(c, key, user.encode(), password.encode()).run()
        except (EOFError, OSError):
            pass
        finally:
            c.close()

    while True:
        threading.Thread(target=one, args=(l.accept()[0],), daemon=True).start()


main()
