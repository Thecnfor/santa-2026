#!/bin/bash
cd /srv/workspace/santa-2026
export PATH=$HOME/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH
while true; do
  sleep 900
  cp search/work/best.csv /tmp/harvest_best.csv
  /tmp/santa_opt/bin/python - <<'PY' > /tmp/pool_for_harvest.json
import json
d={}
for l in open('search/work/pool.jsonl'):
    r=json.loads(l)
    lst=d.setdefault(r['k'],[])
    k=json.dumps(r['p'],separators=(',',':'))
    if k not in {json.dumps(x,separators=(',',':')) for x in lst}: lst.append(r['p'])
json.dump(d, open('/tmp/pool_for_harvest.json','w'), separators=(',',':'))
PY
  OUT=$(target/release/santa ingest /tmp/harvest_best.csv /tmp/pool_for_harvest.json 2>/dev/null | tail -2)
  echo "$(date +%H:%M:%S) harvest: $OUT" >> search/work/harvest.log
done
