# Prints the POSTs of a kenari-fakegw --record file: path, status, auth and attribution headers, body fields.
import json,sys
rows=[json.loads(l) for l in open(sys.argv[1])]
for r in rows:
    if r['method']!='POST': continue
    b=r['body_json'] or {}
    hs={k:v for k,v in r['headers'] if k in('authorization','x-api-key','x-kenari-client')}
    rest={k:v for k,v in b.items() if k not in('messages','tools','stream','stream_options')}
    print(r['method'], r['path'], 'status', r.get('status'), hs, rest)
