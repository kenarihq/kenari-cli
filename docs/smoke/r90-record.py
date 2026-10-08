# R90: prints the requests a kenari-fakegw --record file holds: path, status, how many X-Kenari-Client
# headers and their value, which credential header arrived (value masked by the gateway), and the
# body fields without messages/tools/stream. A 200 means the gateway accepted the real Kenari key.
import json, sys
rows = [json.loads(l) for l in open(sys.argv[1])]
for r in rows:
    if r['method'] != 'POST':
        print('%s %s status %s' % (r['method'], r['path'], r.get('status')))
        continue
    b = r['body_json'] or {}
    hs = r['headers']
    attr = [v for k, v in hs if k == 'x-kenari-client']
    cred = [(k, v) for k, v in hs if k in ('authorization', 'x-api-key', 'api-key', 'x-goog-api-key')]
    rest = {k: v for k, v in b.items() if k not in ('messages', 'tools', 'stream', 'stream_options', 'system', 'input', 'instructions')}
    print('POST %s status %s | x-kenari-client x%d %s | credential headers %s | %s' % (r['path'], r.get('status'), len(attr), attr, cred, json.dumps(rest)[:240]))
