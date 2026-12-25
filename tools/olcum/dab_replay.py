#!/usr/bin/env python3
"""Kayıtlı 2,048 MS/s cf32 IQ'yu gerçek zaman hızında welle-cli'ye besler, aşama sürelerini ölçer.

SDR'ye dokunmaz. Kullanım:
  dab_replay.py cold  <welle-cli> <kayit.cf32> <SID> [deneme] [paralel]
  dab_replay.py warm  <welle-cli> <kayit.cf32>
  dab_replay.py park  <welle-cli> <kayit.cf32> <SID>
"""
import json, os, struct, subprocess, sys, threading, time
from concurrent.futures import ThreadPoolExecutor
from statistics import median

RATE, CHUNK = 2_048_000, 16_384


class Sidecar:
    def __init__(self, binary, sid):
        self.started = time.monotonic()
        self.p = subprocess.Popen([binary, "--memre-pipe", f"{sid:X}", "--framed"],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.events = []  # (t, tür, servis, veri)
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        out = self.p.stdout
        while len(head := out.read(5)) == 5:
            body = out.read(struct.unpack("<I", head[1:])[0])
            now, kind = time.monotonic(), chr(head[0])
            if kind == "S":
                self.events.append((now, kind, 0, json.loads(body)))
            elif kind == "A":
                rate = struct.unpack("<H", body[4:6])[0] * 100
                self.events.append((now, kind, struct.unpack("<I", body[:4])[0], (len(body) - 8) / 4 / rate * 1000))

    def write(self, data):
        self.p.stdin.write(data)
        self.p.stdin.flush()

    def select(self, sid):
        self.write(struct.pack("<II", 0, sid))

    def close(self):
        self.p.kill()
        self.p.wait()


def feed(side, iq, position, until, stop=lambda: False):
    """position'dan başlayarak gerçek zamanda besle, yeni konumu döndür."""
    begin, sent = time.monotonic(), 0
    while time.monotonic() < until and not stop():
        if position + CHUNK > len(iq) // 8:
            position = 0
        side.write(struct.pack("<I", CHUNK) + iq[position * 8:(position + CHUNK) * 8])
        position, sent = position + CHUNK, sent + CHUNK
        time.sleep(max(0, begin + sent / RATE - time.monotonic()))
    return position


def first(events, since, test):
    return next(((e[0] - since) * 1000 for e in events if e[0] >= since and test(e)), None)


def stages(side, since, sid):
    ev = list(side.events)
    audio = [(e[0], e[3]) for e in ev if e[1] == "A" and e[2] == sid and e[0] >= since]
    total, ready = 0, {}
    for t, ms in audio:
        total += ms
        for want in (120, 240):
            if total >= want:
                ready.setdefault(want, (t - since) * 1000)
    # Çalma hemen ilk sesle başlasaydı tamponun hiç boşalmaması için gereken ek bekleme.
    slack, played = 0.0, 0.0
    for t, ms in audio:
        slack = max(slack, (t - audio[0][0]) * 1000 - played)
        played += ms
    return {
        "kilit": first(ev, since, lambda e: e[1] == "S" and e[3]["locked"]),
        "secim": first(ev, since, lambda e: e[1] == "S" and e[3]["selected"]),
        "ses": (audio[0][0] - since) * 1000 if audio else None,
        "pcm120": ready.get(120), "pcm240": ready.get(240), "titreme": slack if audio else None,
    }


def table(rows):
    keys = list(rows[0])
    for k in keys:
        v = [r[k] for r in rows if r[k] is not None]
        print(f"  {k:8} n={len(v)}/{len(rows)}  ortanca={median(v):6.0f}  en az={min(v):6.0f}  en çok={max(v):6.0f} ms" if v else f"  {k:8} yok")


def main():
    mode, binary, path = sys.argv[1:4]
    iq = open(path, "rb").read()
    samples = len(iq) // 8
    if mode == "cold":
        sid, n, par = int(sys.argv[4], 16), int((sys.argv[5:] or [12])[0]), int((sys.argv[6:] or [2])[0])

        def one(i):
            side = Sidecar(binary, sid)
            # Her deneme çerçeve içinde başka bir yerden başlar (96 ms'nin asal kaydırması).
            feed(side, iq, (i * 611_953) % (samples - 5 * RATE), side.started + 4.0,
                 lambda: sum(e[3] for e in list(side.events) if e[1] == "A") > 700)
            r = stages(side, side.started, sid)
            side.close()
            return r
        with ThreadPoolExecutor(par) as pool:
            table(list(pool.map(one, range(n))))
    elif mode == "warm":
        side = Sidecar(binary, 0)
        pos = feed(side, iq, 0, time.monotonic() + 1.5)
        sids = [s["id"] for s in [e for e in side.events if e[1] == "S"][-1][3]["services"]]
        side.select(sids[0])
        pos = feed(side, iq, pos, time.monotonic() + 2.5)
        rows = []
        for i in range(12):
            sid = sids[(i + 1) % len(sids)]
            t = time.monotonic()
            side.select(sid)
            pos = feed(side, iq, pos, t + 0.75 + 0.037 * (i % 5))
            rows.append(stages(side, t, sid))
        table(rows)
        side.close()
    elif mode == "park":
        sid, rows = int(sys.argv[4], 16), []
        side = Sidecar(binary, sid)
        pos = feed(side, iq, 0, time.monotonic() + 3)
        for i in range(8):
            time.sleep(0.4)
            side.select(0xFFFFFFFF)
            side.select(sid)
            t = time.monotonic()
            pos = feed(side, iq, (pos + 700_001 + i * 31_013) % (samples - 3 * RATE), t + 1.6)
            rows.append(stages(side, t, sid))
        table(rows)
        side.close()


main()
