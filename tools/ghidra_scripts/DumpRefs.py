# Dump string references and decompile referencing functions
import os
from ghidra.app.decompiler import DecompInterface
from ghidra.util.task import ConsoleTaskMonitor
from java.io import FileWriter, PrintWriter

keys = ['swupdate', 'update.swu', '/bin/sh', 'M8080', 'aGVsc', '0.0.0.0',
        'listen', 'ServerSocket', 'mg_http', 'websocket', 'Upgrade:',
        '/mnt/UDISK/update', '/mnt/exUDISK/update', 'root', 'password',
        'telnet', 'dropbear', 'adbd', '8899', '8888', '8080']
outdir = os.path.normpath(os.path.join(
    os.path.dirname(os.path.abspath(__file__)), '..', '..', 'artifacts', 'decomp'))
prog = currentProgram
listing = prog.getListing()
fm = prog.getFunctionManager()
refmgr = prog.getReferenceManager()

hits = {}
for data in listing.getDefinedData(True):
    try:
        if not data.hasStringValue():
            continue
        val = str(data.getValue())
    except Exception:
        continue
    low = val.lower()
    if not any(k.lower() in low for k in keys):
        continue
    refs = refmgr.getReferencesTo(data.getAddress())
    funcs = set()
    for r in refs:
        f = fm.getFunctionContaining(r.getFromAddress())
        if f:
            funcs.add(f)
    if funcs:
        hits[data.getAddress()] = (val, funcs)
        print('STR %s %r' % (data.getAddress(), val[:160]))
        for f in funcs:
            print('   FUNC %s %s' % (f.getEntryPoint(), f.getName()))

decomp = DecompInterface()
decomp.openProgram(prog)
mon = ConsoleTaskMonitor()
done = set()
for addr,(val,funcs) in sorted(hits.items()):
    for f in funcs:
        ep = f.getEntryPoint()
        if ep in done: continue
        done.add(ep)
        res = decomp.decompileFunction(f, 60, mon)
        if res and res.decompileCompleted():
            path = '%s/F_%s.c' % (outdir, str(ep))
            fw = FileWriter(path)
            pw = PrintWriter(fw)
            pw.println('// STRING: %s' % val)
            pw.println(res.getDecompiledFunction().getC())
            pw.close()
            print('WROTE %s' % path)
print('DONE %d functions' % len(done))
