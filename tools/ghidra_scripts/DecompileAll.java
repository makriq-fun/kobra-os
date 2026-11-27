import ghidra.app.script.GhidraScript;
import ghidra.app.decompiler.*;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.*;
import ghidra.util.task.ConsoleTaskMonitor;
import java.io.*;

public class DecompileAll extends GhidraScript {
    public void run() throws Exception {
        String outdir = getScriptArgs().length > 0 ? getScriptArgs()[0] : "/tmp/decomp_all";
        new File(outdir).mkdirs();
        FunctionManager fm = currentProgram.getFunctionManager();
        DecompInterface decomp = new DecompInterface();
        decomp.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();
        int n = 0;
        PrintWriter idx = new PrintWriter(new FileWriter(outdir + "/index.txt"));
        for (Function f : fm.getFunctions(true)) {
            DecompileResults res = decomp.decompileFunction(f, 60, mon);
            if (res != null && res.decompileCompleted()) {
                String path = outdir + "/F_" + f.getEntryPoint() + ".c";
                PrintWriter pw = new PrintWriter(new FileWriter(path));
                pw.println("// FUNC " + f.getName() + " @ " + f.getEntryPoint());
                pw.println(res.getDecompiledFunction().getC());
                pw.close();
                idx.println(f.getEntryPoint() + " " + f.getBody().getNumAddresses() + " " + f.getName());
                n++;
            }
        }
        idx.close();
        println("DONE " + n);
    }
}
