# R90: reads the raw environ files a spy / poller copied from /proc/<pid>/environ and says what is in
# them without printing a secret: the number of variables, any value shaped like a Kenari key
# (kn- plus hex), any value that is the Kenari key itself, the variables that hold a stand-in
# (kenari-router- plus hex, shown masked), KENARI_* names, and the proxy variables.
# usage: r90-environ.py <keyfile> <environ-file>...
import re, sys
key = open(sys.argv[1]).read().strip()
kn = re.compile(r'kn-[0-9a-f]{8,}')
si = re.compile(r'kenari-router-[0-9a-f]{16,}')
for path in sys.argv[2:]:
    raw = open(path, 'rb').read().decode('utf-8', 'replace')
    items = [e.split('=', 1) for e in raw.split('\0') if '=' in e]
    names = [n for n, _ in items]
    print('%s: %d variables' % (path, len(items)))
    print('  values containing the Kenari key itself: %s' % ([n for n, v in items if key in v] or 'none'))
    print('  values shaped like a kn- key: %s' % ([n for n, v in items if kn.search(v)] or 'none'))
    print('  names containing the key: %s' % ([n for n in names if key in n] or 'none'))
    print('  stand-in carriers: %s' % ([(n, si.sub('kenari-router-****', v)) for n, v in items if si.search(v)] or 'none'))
    print('  KENARI_API_KEY present: %s' % ('KENARI_API_KEY' in names))
    print('  other KENARI_* names: %s' % sorted(n for n in names if n.startswith('KENARI_') and n != 'KENARI_API_KEY'))
    print('  proxy variables: %s' % ([n for n in names if n.lower() in ('http_proxy', 'https_proxy', 'no_proxy', 'all_proxy')] or 'none'))
