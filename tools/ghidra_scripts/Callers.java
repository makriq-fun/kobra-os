import ghidra.app.script.GhidraScript;
import ghidra.app.decompiler.*;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.*;
import ghidra.program.model.symbol.*;
import ghidra.util.task.ConsoleTaskMonitor;
import java.io.*;
import java.util.*;

public class Callers extends GhidraScript {
    static final long[] TARGETS = {0x1faf14L,0x1f3408L,0x25edc0L,0x243a4L,0x24050L,0x24624L,
        0x1e87acL,0x1e8814L,0x1e7848L,0x25857cL,0x24696cL,0x1ef8a4L,0x1fb2bcL};
    public void run() throws Exception {
        String outdir = "/home/max/.t3/scratch/2026-11-27-linux-root-3d-anycubic-kobra-cfc70f3e/research/artifacts/decomp2";
        new File(outdir).mkdirs();
        FunctionManager fm = currentProgram.getFunctionManager();
        ReferenceManager rm = currentProgram.getReferenceManager();
        DecompInterface dec = new DecompInterface();
        dec.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();
        Set<Address> todo = new LinkedHashSet<>();
        for (long t : TARGETS) {
            Address a = toAddr(t);
            Function f = fm.getFunctionAt(a);
            println("TARGET " + a + " f=" + (f==null?"null":f.getName()));
            if (f != null) todo.add(f.getEntryPoint());
            for (Reference r : rm.getReferencesTo(a)) {
                Function c = fm.getFunctionContaining(r.getFromAddress());
                if (c != null) { todo.add(c.getEntryPoint()); println("  CALLER " + c.getEntryPoint() + " from " + r.getFromAddress()); }
            }
        }
        for (Address ep : todo) {
            Function f = fm.getFunctionAt(ep);
            if (f == null) continue;
            DecompileResults res = dec.decompileFunction(f, 90, mon);
            if (res != null && res.decompileCompleted()) {
                String path = outdir + "/F_" + ep + ".c";
                PrintWriter pw = new PrintWriter(new FileWriter(path));
                pw.println("// FUNC " + f.getName() + " @ " + ep);
                pw.println(res.getDecompiledFunction().getC());
                pw.close();
                println("WROTE " + path);
            }
        }
    }
}
