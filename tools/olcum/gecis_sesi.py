#!/usr/bin/env python3
"""FM -> DAB+ geçişinin çıkış sesini kaydeder ve ölçer. Yalnız HTTP/WebSocket kullanır; hoparlöre ses vermez.

  gecis_sesi.py kaydet <http://localhost:PORT> <cikti.wav> --istasyon fm-99600 [--once 92000] [--sure 26]
  gecis_sesi.py olc <cikti.wav> [--log radyo.log]
  gecis_sesi.py dizi <http://localhost:PORT> <cikti.wav> --adim "ad|istasyon ya da FM kHz|saniye|en çok ms" ...

--istasyon birleşik istasyon kimliğidir (GET /api/v1/stations/unified). Boşsa DAB+ ve FM eşi olan
en güçlü istasyon seçilir. Kayıt, --once FM frekansı çalarken başlar; istasyon 2. saniyede seçilir.
"""
import argparse, array, base64, json, math, os, re, socket, struct, threading, time, urllib.error, urllib.request, wave

RATE = 48000


def websocket(url, path, handle):
    """path'e bağlanır, her iletiyi varış anıyla handle'a verir."""
    host, port = url.split("//")[1].split(":")
    s = socket.create_connection((host, int(port)))
    s.sendall((f"GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\nOrigin: http://localhost:{port}\r\n"
               "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
               f"Sec-WebSocket-Key: {base64.b64encode(os.urandom(16)).decode()}\r\n\r\n").encode())
    f = s.makefile("rb")
    status = f.readline()
    assert b"101" in status, status
    while f.readline().strip():
        pass

    def run():
        while head := f.read(2):
            size = head[1] & 127
            if size > 125:
                size = int.from_bytes(f.read(2 if size == 126 else 8), "big")
            body = f.read(size)
            if head[0] & 15 == 9:  # ping -> pong
                mask = os.urandom(4)
                s.sendall(bytes([0x8A, 0x80 | size]) + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(body)))
            else:
                handle(time.monotonic(), body)
    threading.Thread(target=run, daemon=True).start()


def request(url, path, body=None, method=None):
    r = urllib.request.Request(url + "/api/v1" + path, body and json.dumps(body).encode(),
                               {"Content-Type": "application/json"}, method=method)
    with urllib.request.urlopen(r, timeout=40) as reply:
        return json.load(reply)


def record(a):
    station = a.istasyon
    if not station:
        pairs = [g for g in request(a.url, "/stations/unified")["stations"] if g["fm"] and g["dab"]]
        assert pairs, "FM ve DAB+ eşi olan istasyon yok"
        station = max(pairs, key=lambda g: g["dab"][0]["signal_db"])["id"]
    request(a.url, "/settings", {"dab_fm_auto": True}, "PUT")
    request(a.url, "/tune", {"band": "fm", "freq_khz": a.once})
    time.sleep(1.5)
    frames, events = [], []

    def audio(now, body):
        if body[:4] == b"MRAD":
            frames.append((now, body[16:]))

    def control(now, body):
        try:
            event = json.loads(body)
        except ValueError:
            return
        if event.get("type") in ("tuned", "source_switched"):
            events.append((now, event["type"], event["payload"]))
    websocket(a.url, "/ws/audio", audio)
    websocket(a.url, "/ws/control", control)
    time.sleep(2)
    asked, wall = time.monotonic(), time.time()
    reply = request(a.url, "/tune", {"unified_station_id": station})
    time.sleep(max(0, asked + a.sure - time.monotonic()))
    # Ses konumu çerçeve sayısıdır; olay anı, o ana kadar gelen çerçevelere çevrilir.
    at = lambda t: round(sum(f[0] < t for f in frames) * 0.02, 2)
    with wave.open(a.wav, "wb") as w:
        w.setnchannels(2), w.setsampwidth(2), w.setframerate(RATE)
        w.writeframes(b"".join(f[1] for f in frames))
    notes = [{"sn": at(t), "olay": kind, "kaynak": p.get("to") or p.get("active_source")} for t, kind, p in events]
    json.dump({"istasyon": station, "secim_sn": at(asked), "secim_epoch": wall, "ilk_kaynak": reply["active_source"],
               "olaylar": notes}, open(a.wav + ".json", "w"), ensure_ascii=False, indent=1)
    measure(a)


def sequence(a):
    """Art arda geçişler: her biri için ilk ses kaynağı, süresi ve en uzun sessizlik. Çıkış kodu 0 = GEÇTİ."""
    frames = []

    def audio(now, body):
        if body[:4] == b"MRAD":
            frames.append((now, body[16:]))
    websocket(a.url, "/ws/audio", audio)
    rows, failed = [], []
    for step in a.adim:
        name, target, seconds, limit = step.split("|")
        asked = time.monotonic()
        body = {"band": "fm", "freq_khz": int(target)} if target.isdigit() else {"unified_station_id": target}
        try:
            source = request(a.url, "/tune", body)["active_source"]
        except urllib.error.HTTPError as error:
            source = f"hata {error.code}"
        replied = round((time.monotonic() - asked) * 50)
        time.sleep(max(0, asked + float(seconds) - time.monotonic()))
        quiet = [not any(f[1]) for f in frames if f[0] >= asked]
        # Eski ses, istek işlenene kadar sürer; sessizlik yoksa yeni ses doğrudan bağlanmıştır.
        early = quiet[:replied + 30]
        gap = early.index(True) if True in early else replied
        first = next((i for i in range(gap, len(quiet)) if not quiet[i]), None)
        run = longest = later = 0
        for i, q in enumerate(quiet):
            run = run + 20 if q else 0
            longest = max(longest, run)
            later += 20 * (q and first is not None and i > first)
        ms = None if first is None else first * 20
        ok = ms is not None and source in ("fm", "dab") and max(ms, longest) <= int(limit) and later <= a.tolerans
        rows.append({"gecis": name, "hedef": target, "kaynak": source, "ilk_ses_ms": ms, "en_uzun_sessizlik_ms": longest,
                     "sonraki_sessizlik_ms": later, "sinir_ms": int(limit), "gecti": ok})
        if not ok:
            failed.append(name)
        print(f"{'tamam' if ok else 'SORUN':6} {name:28} {target:10} ilk ses {source:4} {ms} ms, "
              f"en uzun sessizlik {longest} ms, sonradan {later} ms (sınır {limit})", flush=True)
    if not any(row["kaynak"] == "dab" for row in rows):
        failed.append("hiçbir geçiş DAB+ ile başlamadı")
    with wave.open(a.wav, "wb") as w:
        w.setnchannels(2), w.setsampwidth(2), w.setframerate(RATE)
        w.writeframes(b"".join(f[1] for f in frames))
    json.dump(rows, open(a.wav + ".json", "w"), ensure_ascii=False, indent=1)
    print("SONUÇ: " + ("KALDI (" + ", ".join(failed) + ")" if failed else "GEÇTİ"))
    raise SystemExit(bool(failed))


def tempo(log, since):
    """FM yedeği yalnız ses yavaşlatılarak birikir: ortalama hız = 1 - yedek / geçen süre."""
    for line in open(log, errors="replace"):
        line = re.sub(r"\x1b\[[0-9;]*m", "", line)
        if "DAB+ yoklaması başladı" in line and (m := re.search(r"reserve_ms=(\d+)", line)):
            stamp = time.strptime(line[:19], "%Y-%m-%dT%H:%M:%S")
            gone = __import__("calendar").timegm(stamp) + float("0" + line[19:26]) - since
            if gone > 0:
                return int(m[1]), gone
    return None


def goertzel_bands(mono):
    """20 ms'lik pencerelerde 5 kHz üstü / toplam enerji oranı (dB): boğuklaşma göstergesi."""
    # Birinci dereceden fark süzgeçleri yeter: mutlak değer değil, önce/sonra farkı okunur.
    hp = last = 0.0
    total = high = 1e-9
    k = math.exp(-2 * math.pi * 5000 / RATE)
    for x in mono:
        hp = k * (hp + x - last)
        last = x
        total += x * x
        high += hp * hp
    return 10 * math.log10(high / total)


def measure(a):
    info = json.load(open(a.wav + ".json"))
    with wave.open(a.wav) as w:
        pcm = array.array("h", w.readframes(w.getnframes()))
    start = round(info["secim_sn"] * RATE)
    frames = [pcm[i * 2:(i + 960) * 2] for i in range(start, len(pcm) // 2 - 959, 960)]
    loud = [any(f) for f in frames]
    quiet = loud.index(False) if False in loud else 0
    first = next((i for i in range(quiet, len(loud)) if loud[i]), None)
    info["ilk_ses_ms"] = None if first is None else first * 20
    info["sonraki_sessizlik_ms"] = 0 if first is None else 20 * loud[first:].count(False)
    left = pcm[start * 2::2]
    info["en_buyuk_sicrama"] = max(abs(left[i] - left[i - 1]) for i in range(1, len(left)))
    info["tiz_orani_db"] = [round(goertzel_bands(left[i:i + RATE]), 1) for i in range(0, len(left) - RATE + 1, RATE)]
    info["duzey_db"] = [round(20 * math.log10(math.sqrt(sum(x * x for x in left[i:i + RATE]) / RATE) / 32768 + 1e-6), 1)
                        for i in range(0, len(left) - RATE + 1, RATE)]
    if a.log and (found := tempo(a.log, info["secim_epoch"])):
        reserve, gone = found
        info["fm_yedek_ms"], info["yoklamaya_kadar_sn"] = reserve, round(gone, 1)
        info["fm_hizi_yuzde"] = round(100 - reserve / gone / 10, 1)
    json.dump(info, open(a.wav + ".json", "w"), ensure_ascii=False, indent=1)
    print(json.dumps(info, ensure_ascii=False))


p = argparse.ArgumentParser()
s = p.add_subparsers(dest="mode", required=True)
k = s.add_parser("kaydet")
k.add_argument("url")
k.add_argument("wav")
k.add_argument("--istasyon")
k.add_argument("--once", type=int, default=92000)
k.add_argument("--sure", type=float, default=26)
o = s.add_parser("olc")
o.add_argument("wav")
d = s.add_parser("dizi")
d.add_argument("url")
d.add_argument("wav")
d.add_argument("--adim", action="append", required=True)
d.add_argument("--tolerans", type=int, default=40, help="ses başladıktan sonra izin verilen toplam sessizlik (ms)")
for q in (k, o):
    q.add_argument("--log")
a = p.parse_args()
{"kaydet": record, "olc": measure, "dizi": sequence}[a.mode](a)
