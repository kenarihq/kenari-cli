import json,sys
for l in open(sys.argv[1]):
    r=json.loads(l)
    if r['method']=='POST':
        b=r['body_json']; print(r['path'], r.get('status'), {k:b[k] for k in ('model','thinking','output_config','reasoning','reasoning_effort') if k in b})
