import sys,gzip,re,array,zlib
name=None; out=array.array('Q')
for l in sys.stdin:
    if l.startswith('  ') and not l.startswith('   ') and l.rstrip().endswith(':'): name=l.strip()[:-1]
    elif 'Block counts: [' in l and name and ('engine' in name or 'phase_' in name) and 'integration' not in name.split('::')[0][:14]:
        h=zlib.crc32(name.encode())<<32
        for i,c in enumerate(l.split('[',1)[1].rstrip().rstrip(']').split(', ')):
            if c and c!='0': out.append(h|i)
with gzip.open(sys.argv[1],'wb') as f: f.write(out.tobytes())
print('regions',len(out),file=sys.stderr)
