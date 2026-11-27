import ghidra.app.script.GhidraScript;
import ghidra.app.decompiler.*;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.*;
import ghidra.util.task.ConsoleTaskMonitor;
import java.io.*;

public class DecompileAt extends GhidraScript {
    public void run() throws Exception {
        String outdir = getScriptArgs()[0];
        new File(outdir).mkdirs();
        FunctionManager fm = currentProgram.getFunctionManager();
        DecompInterface decomp = new DecompInterface();
        decomp.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();
        for (int i = 1; i < getScriptArgs().length; i++) {
            long v = Long.parseLong(getScriptArgs()[i].replace("0x",""), 16);
            Address a = toAddr(v);
            Function f = fm.getFunctionAt(a);
            if (f == null) { println("NO FUNC " + a); continue; }
            DecompileResults res = decomp.decompileFunction(f, 90, mon);
            if (res != null && res.decompileCompleted()) {
                String path = outdir + "/F_" + a + ".c";
                PrintWriter pw = new PrintWriter(new FileWriter(path));
                pw.println("// FUNC " + f.getName() + " @ " + a);
                pw.println(res.getDecompiledFunction().getC());
                pw.close();
                println("WROTE " + path);
            }
        }
    }
}
