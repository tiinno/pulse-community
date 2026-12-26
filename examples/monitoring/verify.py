"""Check the disposable Grafana lab from the Docker host with Python 3."""
import json
import math
import os
import time
from pathlib import Path
from urllib.request import Request, urlopen

port = int(os.getenv("PULSE_LAB_PORT", "33000"))


def api(path, payload=None):
    body = None if payload is None else json.dumps(payload).encode()
    request = Request(f"http://127.0.0.1:{port}/api/{path}", data=body,
                      headers={"Content-Type": "application/json"})
    with urlopen(request, timeout=10) as response:
        return json.load(response)


def check(filename, required):
    path = Path(__file__).resolve().parents[2] / "dashboards" / filename
    reference = json.loads(path.read_text(encoding="utf-8"))
    uid = reference["uid"]
    expected = {(panel["id"], target["refId"]): target["expr"]
                for panel in reference["panels"] for target in panel["targets"]}
    dashboard = api("dashboards/uid/" + uid)["dashboard"]
    seen = set()
    for panel in dashboard["panels"]:
        for target in panel["targets"]:
            key = (panel["id"], target["refId"])
            if key in seen or target["expr"] != expected.get(key):
                raise RuntimeError(f"Unexpected query in {uid} {key}")
            now = int(time.time() * 1000)
            query = dict(target, datasource={"uid": "pulse-prom", "type": "prometheus"},
                         instant=True, range=False, intervalMs=15000, maxDataPoints=100)
            result = api("ds/query", {"from": str(now - 300000), "to": str(now),
                                     "queries": [query]})["results"][target["refId"]]
            if result.get("error") or result.get("status", 200) != 200:
                raise RuntimeError(f"Query failed in {uid} {key}")
            numbers = [v for frame in result["frames"] if frame["data"]["values"]
                       for v in frame["data"]["values"][-1]
                       if isinstance(v, (float, int)) and math.isfinite(v)]
            if key in required and not numbers:
                raise RuntimeError(f"No sample in {uid} {key}. Wait for two fresh scrapes.")
            if uid == "pulse-collectors" and key == (1, "A") and numbers != [1]:
                raise RuntimeError("Pulse scrape is down")
            seen.add(key)
            print(uid, panel["title"], key[1], len(numbers), "numeric samples")
    if seen != expected.keys() or not required <= seen:
        raise RuntimeError(f"Missing queries in {uid}")


if __name__ == "__main__":
    check("host.json", {(i, "A") for i in (1, 2, 3, 5, 6)})
    check("collectors.json", {(1, "A"), (2, "A")})
