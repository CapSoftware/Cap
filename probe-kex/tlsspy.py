"""TCP relay that logs the TLS key exchange of every connection it carries.

usage: sudo python3 tlsspy.py <listen port> <log file> host=ip[:port][,host=ip[:port]...]
Point a hostname at 127.0.0.1 in /etc/hosts and run this on 443; it reads
the SNI, connects to the real address and logs the ClientHello key shares
and the group the server picked (or a HelloRetryRequest).
"""
import socket
import struct
import sys
import threading
import time

PORT, LOG, MAP = int(sys.argv[1]), sys.argv[2], dict(kv.split("=") for kv in sys.argv[3].split(","))
NAMES = {0x11EC: "X25519MLKEM768", 0x001D: "X25519", 0x0017: "secp256r1", 0x0018: "secp384r1",
         0x6399: "X25519Kyber768Draft00", 0x0200: "MLKEM512", 0x0201: "MLKEM768", 0x0202: "MLKEM1024",
         0x11EB: "SecP256r1MLKEM768", 0x11ED: "SecP384r1MLKEM1024"}
HRR = bytes.fromhex("CF21AD74E59A6111BE1D8C021E65B891C2A211167ABB8C5E079E09E2C8A8339C")
lock = threading.Lock()


def name(g):
    return NAMES.get(g, hex(g))


def log(line):
    with lock, open(LOG, "a") as f:
        f.write(f"{time.strftime('%H:%M:%S')} {line}\n")


def read_record(sock, buf):
    while len(buf) < 5:
        d = sock.recv(65536)
        if not d:
            return None, buf
        buf += d
    n = struct.unpack(">H", buf[3:5])[0]
    while len(buf) < 5 + n:
        d = sock.recv(65536)
        if not d:
            return None, buf
        buf += d
    return buf[: 5 + n], buf


def extensions(body, offset):
    out = {}
    if offset + 2 > len(body):
        return out
    end = offset + 2 + struct.unpack(">H", body[offset:offset + 2])[0]
    i = offset + 2
    while i + 4 <= end:
        t, n = struct.unpack(">HH", body[i:i + 4])
        out[t] = body[i + 4:i + 4 + n]
        i += 4 + n
    return out


def client_hello(record):
    hs = record[5:]
    body = hs[4:]
    i = 2 + 32
    i += 1 + body[i]
    i += 2 + struct.unpack(">H", body[i:i + 2])[0]
    i += 1 + body[i]
    ext = extensions(body, i)
    sni = ""
    if 0 in ext:
        sni = ext[0][5:].decode(errors="replace")
    shares = []
    ks = ext.get(0x33, b"")
    j = 2
    while j + 4 <= len(ks):
        g, n = struct.unpack(">HH", ks[j:j + 4])
        shares.append(name(g))
        j += 4 + n
    groups = []
    sg = ext.get(0x0A, b"")
    for j in range(2, len(sg), 2):
        groups.append(name(struct.unpack(">H", sg[j:j + 2])[0]))
    return sni, shares, groups, len(record)


def server_hello(record):
    if record[0] != 22 or record[5] != 2:
        return f"record type {record[0]}"
    body = record[9:]
    version = struct.unpack(">H", body[0:2])[0]
    random = body[2:34]
    i = 34
    i += 1 + body[i]
    i += 2 + 1
    ext = extensions(body, i)
    sv = ext.get(0x2B)
    if sv:
        version = struct.unpack(">H", sv[:2])[0]
    ks = ext.get(0x33, b"")
    group = name(struct.unpack(">H", ks[:2])[0]) if len(ks) >= 2 else "none"
    kind = "HelloRetryRequest" if random == HRR else "ServerHello"
    vname = {0x0304: "TLS1.3", 0x0303: "TLS1.2"}.get(version, hex(version))
    return f"{kind} {vname} group={group}"


def pipe(a, b):
    try:
        while (d := a.recv(65536)):
            b.sendall(d)
    except OSError:
        pass
    finally:
        for s in (a, b):
            try:
                s.close()
            except OSError:
                pass


def handle(c):
    try:
        record, buf = read_record(c, b"")
        if not record:
            return
        sni, shares, groups, size = client_hello(record)
        target = MAP.get(sni)
        if not target:
            log(f"{sni} unknown host")
            return
        ip, _, port = target.partition(":")
        u = socket.create_connection((ip, int(port or 443)), timeout=90)
        u.sendall(buf)
        srec, sbuf = read_record(u, b"")
        sh = server_hello(srec) if srec else "no reply"
        log(f"{sni} clienthello={size}B keyshares={'+'.join(shares)} groups={','.join(groups[:6])} -> {sh}")
        c.sendall(sbuf)
        u.settimeout(None)
        threading.Thread(target=pipe, args=(u, c), daemon=True).start()
        pipe(c, u)
    except Exception as error:  # noqa: BLE001
        log(f"error {error!r}")
        try:
            c.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            c.close()
        except OSError:
            pass


s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", PORT))
s.listen(128)
while True:
    conn, _ = s.accept()
    threading.Thread(target=handle, args=(conn,), daemon=True).start()
