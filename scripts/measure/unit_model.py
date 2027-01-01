"""Fit a local, data-only My synth profile from two passes and an optional climate log."""
import argparse
import json
from pathlib import Path
import numpy as np
from unit_survey import NAMES


def history(path):
    runs = []
    for line in path.read_text().splitlines():
        row = json.loads(line)
        m = row.get("minutes_since_power_on")
        if m is None or not 0 <= m <= 1440 or row['source'] != 'calibrate_tuning':
            continue
        if not all(p and p['keys'] == 12 and abs(p['bare_cents']) < 200 for p in row['panels']):
            continue
        start = row['at_unix_s'] - 60*m
        if not runs or abs(start-runs[-1][0]) > 180:
            runs.append((start, []))
        runs[-1][1].append([m]+[p['bare_cents'] for p in row['panels']])
    return [sorted(points) for _, points in runs if len(points) >= 2]


def thermal(rows):
    # Only matched measurements: same probe key, patch, tuning and sensor position.
    if len(rows) < 5:
        return None
    temp, *cents = np.asarray(rows, dtype=float).T
    if len(cents) != 3 or np.ptp(temp)<3 or not np.isfinite(rows).all():
        return None
    def slopes(y):
        pairs = [(a,b) for a in range(len(temp)) for b in range(a)
                 if abs(temp[a]-temp[b])>=1]
        return float(np.median([(y[a]-y[b])/(temp[a]-temp[b]) for a,b in pairs]))
    return dict(low=float(min(temp)), high=float(max(temp)), count=len(temp),
                cents_per_c=[slopes(y) for y in cents])


def model(first, second, keyboard, drift, temperatures):
    def order(rows):
        if sorted(x['panel'] for x in rows)!=sorted(NAMES):
            raise ValueError("Supply all three panels once per pass")
        return sorted(rows, key=lambda x:NAMES.index(x['panel']))
    panels=[]
    if len({p['sha256'] for p in first+second})!=6:
        raise ValueError("Each pass requires an independent recording")
    for p,q,old in zip(order(first),order(second),keyboard['panels'],strict=True):
        if p['reference']!=q['reference'] or p['reference']!=48-old['offset']:
            raise ValueError("Register changed between takes")
        keys=[]
        for a,b,prior in zip(p['keys'],q['keys'],old['keys'],strict=True):
            key={k:None if a[k] is None or b[k] is None else round((a[k]+b[k])/2,3)
                 for k in a}
            key['spread']=round(abs(a['cents']-b['cents']),2)
            key['delta']=round(key['cents']-prior[0],2) if prior else None
            keys.append(key)
        panels.append(dict(keys=keys, decay=p['decay'], decay_repeat=q['decay'],
                           bands=p['bands'],repeat=q['bands'],reference=p['reference'],
                           r2_intensity_cc=[p.get('r2_intensity_cc'), q.get('r2_intensity_cc')],
                           sources=[p['sha256'],q['sha256']]))
    return dict(version=1, panels=panels, warmup=history(drift), temperature=thermal(temperatures))


if __name__ == '__main__':
    ap=argparse.ArgumentParser(description=__doc__)
    for field in ['first','second','keyboard','drift']:
        ap.add_argument(field,type=Path)
    ap.add_argument('--temperatures',type=Path)
    a=ap.parse_args()
    read=lambda p:json.loads(p.read_text())
    profile=model(read(a.first),read(a.second),read(a.keyboard),a.drift,
                  read(a.temperatures) if a.temperatures else [])
    print(json.dumps(profile,allow_nan=False))
