#!/usr/bin/env python3
"""fm_tarama_olc.sh'nin yardımcısı: taramaları API'den çalıştırır, sonucu dar bant ölçümüyle kıyaslar."""
import json, sys, time, urllib.request
from datetime import datetime, timezone


def call(url, body=None, method=None):
    data = json.dumps(body).encode() if body is not None else None
    request = urllib.request.Request(url, data, {"Content-Type": "application/json"}, method=method)
    with urllib.request.urlopen(request, timeout=40) as reply:
        return json.load(reply)


def scan(base, path):
    api = base + "/api/v1"
    for _ in range(100):
        try:
            call(api + "/health")
            break
        except OSError:
            time.sleep(0.2)
    # Sahibin ayarları. İstek, alıcının açılışı bitince yanıtlanır.
    call(api + "/settings", {"dab_fm_auto": False, "fm_scan_threshold_db": 10, "rf_gain_mode": "channel_auto"}, "PUT")
    runs = []
    for _ in range(3):
        start, clock = datetime.now(timezone.utc), time.monotonic()
        call(api + "/scan/start", {"band": "fm", "rds_peek": True})
        while (state := call(api + "/state")["scan"])["status"] == "running":
            if time.monotonic() - clock > 60:
                sys.exit("Tarama 60 saniyede bitmedi")
            time.sleep(0.05)
        seconds = time.monotonic() - clock
        if state["status"] != "complete":
            sys.exit(f"Tarama başarısız: {state}")
        stations = call(api + "/stations")
        stations = stations.get("stations", stations) if isinstance(stations, dict) else stations
        found = {
            s["freq_khz"]: [round(s["signal_db"], 1), s.get("rds_ps") or s.get("rds_pi") or ""]
            for s in stations
            if s["band"] == "fm" and s.get("last_heard_at")
            and datetime.fromisoformat(s["last_heard_at"][:26].rstrip("Z").split("+")[0] + "+00:00") >= start
        }
        if len(found) != state["found_count"]:
            print(f"uyarı: sayaç {state['found_count']}, listede {len(found)}")
        print(f"  {len(found)} istasyon, {seconds:.1f} sn")
        runs.append({"saniye": seconds, "istasyon": found})
    json.dump(runs, open(path, "w"), ensure_ascii=False)


def table(folder):
    load = lambda name: json.load(open(f"{folder}/{name}.json"))
    truth = {r["freq_khz"]: r for r in load("gercek")}
    runs = {name: [{int(f): v for f, v in r["istasyon"].items()} for r in load(name)] for name in ("once", "sonra")}
    seconds = {name: [r["saniye"] for r in load(name)] for name in runs}
    clear = {f for f, r in truth.items() if r["durum"] == "net"}
    some = {f for f, r in truth.items() if r["durum"] != "yok"}
    fmt = lambda freqs: ", ".join(f"{f / 1000:.1f}" for f in sorted(freqs)) or "yok"
    print(f"Dar bantta net: {len(clear)}, sınırda: {len(some - clear)} ({fmt(some - clear)})\n")
    print("| | Önce | Sonra |\n|---|---|---|")
    rows = {
        "Bulunan (3 tarama)": lambda r: " / ".join(str(len(x)) for x in r),
        "Üçünde de aynı çıkan": lambda r: f"{len(set.intersection(*map(set, r)))} / {len(set.union(*map(set, r)))}",
        "Kaçan net istasyon (tarama başına)": lambda r: " / ".join(str(len(clear - set(x))) for x in r),
        "Hayalet (tarama başına)": lambda r: " / ".join(str(len(set(x) - some)) for x in r),
    }
    for title, value in rows.items():
        print(f"| {title} | {value(runs['once'])} | {value(runs['sonra'])} |")
    print("| Süre (sn) | " + " | ".join(" / ".join(f"{s:.1f}" for s in seconds[n]) for n in runs) + " |\n")
    for name, title in (("once", "Önce"), ("sonra", "Sonra")):
        print(f"{title}, en az bir taramada kaçan net: {fmt(clear - set.intersection(*map(set, runs[name])))}  ")
        print(f"{title}, en az bir taramada hayalet: {fmt(set.union(*map(set, runs[name])) - some)}\n")
    print("| MHz | Dar bant | SNR | Pilot | Gürültü dB | Önce | Sonra | Ad |\n|---|---|---|---|---|---|---|---|")
    for freq in sorted(some.union(*runs["once"], *runs["sonra"])):
        r = truth[freq]
        hits = [sum(freq in x for x in runs[n]) for n in ("once", "sonra")]
        name = next((x[freq][1] for x in runs["sonra"] + runs["once"] if freq in x and x[freq][1]), "")
        print(f"| {freq / 1000:.1f} | {r['durum']} | {r['snr_db']:.1f} | {'var' if r['pilot'] else 'yok'} | "
              f"{r['gurultu_db']:.0f} | {hits[0]}/3 | {hits[1]}/3 | {name.strip()} |")


if sys.argv[1] == "tara":
    scan(*sys.argv[2:4])
else:
    table(sys.argv[2])
