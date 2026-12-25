#!/usr/bin/env python3
"""Bir memre-radio sürümünü yük altında çalıştırır, sesin nerede kesildiğini loglardan toplar.

  ses_yuk_olc.py <ad> <memre-radio> <welle-cli> [--istasyon 92000 | 220352:3575] [--sakin 6]
                 [--yuk 20] [--ses 0] [--kapi 8797] [--surec 20] [--json dosya]
Kaynak MEMRE_SOURCE ile seçilir (uhd, replay, mock). Yükü kendisi başlatır ve kapatır.
"""
import argparse, json, os, re, signal, subprocess, sys, tempfile, time, urllib.request

p = argparse.ArgumentParser()
p.add_argument("ad"); p.add_argument("radyo"); p.add_argument("welle")
p.add_argument("--istasyon", default="92000")
p.add_argument("--sakin", type=float, default=6)
p.add_argument("--yuk", type=float, default=20)
p.add_argument("--ses", type=float, default=0.0, help="Mac ses düzeyi; 0 sessiz ölçer")
p.add_argument("--kapi", type=int, default=8797)
p.add_argument("--surec", type=int, default=2 * os.cpu_count())
p.add_argument("--yuk-komut", help="yapay yük yerine çalıştırılacak kabuk komutu; --yuk saniyede kesilir")
p.add_argument("--json")
a = p.parse_args()
url = f"http://localhost:{a.kapi}/api/v1"


def call(method, path, body, timeout=30):
    r = urllib.request.Request(url + path, json.dumps(body).encode() if body is not None else None,
                               {"Content-Type": "application/json"}, method=method)
    return urllib.request.urlopen(r, timeout=timeout).read()


def cpu(pids):
    out = subprocess.run(["ps", "-o", "time=", "-p", ",".join(map(str, pids))], capture_output=True, text=True).stdout
    total = 0.0
    for line in out.split():
        part = 0.0
        for piece in line.split(":"):
            part = part * 60 + float(piece)
        total += part
    return total


def summary(rows):
    first, last = rows[0], rows[-1]
    peak = lambda k: max(r[k] for r in rows[1:])
    dips = [r["macdip"] for r in rows[1:] if r["macdip"] >= 0]
    out = {k: round(last[k] - first[k], 1) for k in ("macsessiz", "mac", "fm", "dab", "atlanan", "pcmatilan", "tasma")}
    out |= {"tik_en_gec": peak("tik"), "rf_en_uzun": peak("rf"), "dab_ara": peak("dabara"),
            "mac_en_az": min(dips, default=-1), "sayfa": sum(r["sayfa"] for r in rows[1:])}
    # 9 sn'lik DAB+ kaydı başa sararken yüksüz de yaklaşık 0,5 sn bozulur. O saniyeleri ayır.
    loop = {j for i, r in enumerate(rows) if 480 <= r["dabara"] < 600 for j in (i - 1, i, i + 1)}
    out["dab_sarma_disi"] = round(sum(rows[i]["dab"] - rows[i - 1]["dab"] for i in range(1, len(rows)) if i not in loop), 1)
    out["dab_ara_sarma_disi"] = max((rows[i]["dabara"] for i in range(1, len(rows)) if i not in loop), default=0)
    return out


temp = tempfile.TemporaryDirectory()
log_path = os.path.join(temp.name, "log")
env = os.environ | {"MEMRE_HOST": "127.0.0.1", "MEMRE_PORT": str(a.kapi), "MEMRE_DATA_DIR": temp.name + "/veri",
                    "MEMRE_DEFAULT_AUDIO_OUTPUT": "both", "MEMRE_LOCALHOST_BYPASS": "true",
                    "MEMRE_WELLE_CLI": os.path.abspath(a.welle), "MEMRE_SES_OLCUM": "1"}
log = open(log_path, "w")
radio = subprocess.Popen([os.path.abspath(a.radyo)], env=env, stdout=log, stderr=log)
load = None


def rows():
    return [{k: float(v) for k, v in re.findall(r"(\w+)=(-?[\d.]+)", line)}
            for line in open(log_path, errors="replace") if line.startswith("SES ")]


try:
    for _ in range(150):
        try:
            call("GET", "/health", None, 1)
            break
        except OSError:
            time.sleep(0.1)
    call("PUT", "/audio", {"mac_volume": a.ses})
    call("PUT", "/settings", {"dab_fm_auto": False}, 60)
    freq, _, sid = a.istasyon.partition(":")
    tune = {"band": "dab" if sid else "fm", "freq_khz": int(freq)} | ({"service_id": sid} if sid else {})
    call("POST", "/tune", tune)
    time.sleep(3)
    kids = subprocess.run(["pgrep", "-P", str(radio.pid)], capture_output=True, text=True).stdout.split()
    pids = [radio.pid, *map(int, kids)]
    n, used, t = len(rows()), cpu(pids), time.monotonic()
    time.sleep(a.sakin)
    calm_cpu = 100 * (cpu(pids) - used) / (time.monotonic() - t)
    m = len(rows())
    maker = os.path.join(os.path.dirname(os.path.abspath(__file__)), "yuk_uret.py")
    command = ["/bin/sh", "-c", a.yuk_komut] if a.yuk_komut else [sys.executable, maker, str(a.yuk), str(a.surec)]
    load = subprocess.Popen(command, start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        load.wait(a.yuk + (0 if a.yuk_komut else 15))
    except subprocess.TimeoutExpired:
        os.killpg(load.pid, signal.SIGTERM)
    time.sleep(1.2)
    every = rows()
    result = {"ad": a.ad, "istasyon": a.istasyon, "sakin_cpu": round(calm_cpu, 1),
              "sakin": summary(every[n - 1:m]), "yuk": summary(every[m - 1:])}
    for key in ("sakin", "yuk"):
        print(f"{a.ad:6} {a.istasyon:12} {key:5}", " ".join(f"{k}={v}" for k, v in result[key].items()))
    print(f"{a.ad:6} sakin CPU %{result['sakin_cpu']}")
    if a.json:
        json.dump(result, open(a.json, "w"), indent=1)
except Exception:
    log.flush()
    print("".join(open(log_path, errors="replace").readlines()[-15:]), file=sys.stderr)
    raise
finally:
    if load and load.poll() is None:
        os.killpg(load.pid, signal.SIGTERM)
    radio.terminate()
    try:
        radio.wait(8)
    except subprocess.TimeoutExpired:
        radio.kill()
