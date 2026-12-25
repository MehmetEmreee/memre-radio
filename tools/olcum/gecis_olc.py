#!/usr/bin/env python3
"""İstasyon geçişini dinleyicinin gözünden ölçer: POST /tune anından ses akışındaki ilk yeni sese.

Yalnız HTTP ve WebSocket kullanır, eski sürümle de çalışır. Yaklaşık 30 saniye sürer.
  gecis_olc.py olc <http://localhost:PORT> <sonuc.json> --fm 92000,99600,107000 \\
                   --dab 220352:3575,3209,3213 [--dab2 227360:3219]
  gecis_olc.py karsilastir <once.json> <sonra.json>
İlk FM ziyareti, kayıtlı kazancı olmayan --fm frekanslarında ilk turda ölçülür.
"""
import argparse, base64, json, os, socket, struct, threading, time, urllib.error, urllib.request
from statistics import median


class Audio:
    """/ws/audio dinleyicisi: her 20 ms'lik çerçevenin varış anı ve sessiz olup olmadığı."""

    def __init__(self, host, port):
        self.s = socket.create_connection((host, port))
        self.s.sendall((f"GET /ws/audio HTTP/1.1\r\nHost: localhost:{port}\r\nOrigin: http://localhost:{port}\r\n"
                        "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
                        f"Sec-WebSocket-Key: {base64.b64encode(os.urandom(16)).decode()}\r\n\r\n").encode())
        self.f = self.s.makefile("rb")
        status = self.f.readline()
        assert b"101" in status, status
        while self.f.readline().strip():
            pass
        self.frames = []
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while head := self.f.read(2):
            size = head[1] & 127
            if size > 125:
                size = int.from_bytes(self.f.read(2 if size == 126 else 8), "big")
            body, now = self.f.read(size), time.monotonic()
            if head[0] & 15 == 9:  # ping → pong
                mask = os.urandom(4)
                self.s.sendall(bytes([0x8A, 0x80 | size]) + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(body)))
            if body[:4] == b"MRAD":
                self.frames.append((now, not any(body[16:])))


class Meter:
    def __init__(self, url):
        self.url = url
        host, port = url.split("//")[1].split(":")
        self.audio = Audio(host, int(port))
        self.rows = []

    def tune(self, freq, sid=None):
        body = {"band": "dab" if sid else "fm", "freq_khz": freq}
        if sid:
            body["service_id"] = sid
        request = urllib.request.Request(self.url + "/api/v1/tune", json.dumps(body).encode(),
                                         {"Content-Type": "application/json"})
        start = time.monotonic()
        try:
            with urllib.request.urlopen(request, timeout=20) as reply:
                code = reply.status
        except urllib.error.HTTPError as error:
            code = error.code
        return start, time.monotonic(), code

    def measure(self, kind, freq, sid=None, tune=None, settle=0.8):
        start, replied, code = tune() if tune else self.tune(freq, sid)
        row = {"tur": kind, "hedef": f"{freq}/{sid}" if sid else str(freq), "kod": code,
               "yanit_ms": round((replied - start) * 1000)}
        deadline, sound = replied + 4, None
        while code == 200 and sound is None and time.monotonic() < deadline:
            time.sleep(0.01)
            frames = [f for f in list(self.audio.frames) if f[0] >= start]
            quiet = next((i for i, f in enumerate(frames) if f[1]), None)
            if quiet is not None:
                sound = next((f[0] for f in frames[quiet:] if not f[1]), None)
            elif frames and frames[-1][0] > replied + 0.6:
                # Hiç sessiz çerçeve yok: eski ses doğrudan yenisine bağlandı.
                sound = next(f[0] for f in frames if f[0] >= replied)
        if sound:
            time.sleep(max(0, sound + settle - time.monotonic()))
            row["ses_ms"] = round((sound - start) * 1000)
            row["kesinti_ms"] = 20 * sum(f[1] for f in list(self.audio.frames) if f[0] > sound)
        self.rows.append(row)
        print(row, flush=True)

    def rapid(self, freq, sids):
        """100 ms arayla art arda istek; süre son isteğin anından ölçülür."""
        def tune():
            early = [threading.Thread(target=self.tune, args=(freq, sid)) for sid in sids[:-1]]
            for thread in early:
                thread.start()
                time.sleep(0.1)
            return self.tune(freq, sids[-1])
        self.measure("hizli art arda (DAB+)", freq, sids[-1], tune)


def run(args):
    m = Meter(args.url)
    fm = [int(f) for f in args.fm.split(",")]
    freq, sids = args.dab.split(":")
    freq, sids = int(freq), sids.split(",")
    m.tune(fm[0])
    time.sleep(1.5)
    for f in fm[1:]:
        m.measure("FM -> FM ilk ziyaret", f)
    for f in fm:
        m.measure("FM -> FM kayitli", f)
    m.measure("FM -> DAB+ ilk", freq, sids[0])
    for sid in sids[1:] + sids[:1]:
        m.measure("DAB+ ayni ensemble", freq, sid)
    for i in range(2):
        m.measure("DAB+ -> FM", fm[i % len(fm)])
        m.measure("FM -> DAB+ geri donus", freq, sids[i % len(sids)])
    if args.dab2:
        other, sid = args.dab2.split(":")
        m.measure("DAB+ baska ensemble ilk", int(other), sid)
        m.measure("DAB+ ensemble geri donus", freq, sids[0])
        m.measure("DAB+ ensemble geri donus", int(other), sid)
        m.measure("DAB+ ensemble geri donus", freq, sids[0])
    m.rapid(freq, sids[1:] + sids[1:2])
    m.tune(fm[0])
    time.sleep(1)
    m.rapid(freq, sids)
    json.dump(m.rows, open(args.out, "w"), ensure_ascii=False, indent=1)


def compare(paths):
    data = [json.load(open(p)) for p in paths]
    kinds = list(dict.fromkeys(r["tur"] for rows in data for r in rows))
    print("| Geçiş | " + " | ".join(f"{os.path.basename(p)}: yanıt / ilk ses (en az–en çok) / kesinti" for p in paths) + " |")
    print("|---" * (len(paths) + 1) + "|")
    for kind in kinds:
        cells = []
        for rows in data:
            rows = [r for r in rows if r["tur"] == kind]
            heard = [r["ses_ms"] for r in rows if "ses_ms" in r]
            cells.append(f"{median(r['yanit_ms'] for r in rows):.0f} / **{median(heard):.0f}** ({min(heard)}–{max(heard)}, "
                         f"{len(heard)}/{len(rows)}) / {sum(r['kesinti_ms'] for r in rows if 'ses_ms' in r)} ms" if heard else "ses yok")
        print(f"| {kind} | " + " | ".join(cells) + " |")


p = argparse.ArgumentParser()
s = p.add_subparsers(dest="mode", required=True)
o = s.add_parser("olc")
o.add_argument("url")
o.add_argument("out")
o.add_argument("--fm", required=True)
o.add_argument("--dab", required=True)
o.add_argument("--dab2")
c = s.add_parser("karsilastir")
c.add_argument("files", nargs="+")
a = p.parse_args()
run(a) if a.mode == "olc" else compare(a.files)
