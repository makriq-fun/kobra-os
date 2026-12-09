import ghidra.app.script.GhidraScript;
import ghidra.app.decompiler.*;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.*;
import ghidra.program.model.symbol.*;
import ghidra.util.task.ConsoleTaskMonitor;
import java.io.*;
import java.util.*;

public class DumpDspFw extends GhidraScript {
    public void run() throws Exception {
        String[] keys = {"sched_main","msgboxx","share_space","DSP_ARM","ARM_DSP","timer_reset",
            "need_more_data","MESSAGE_SYNC","msgseq","crc","nak","queue empty","write space",
            "IrMC","cmd","uart","adc","limit","gpio","i2c","pwm","adxl","temperature","motor",
            "event","led","buttons","lcd","usb","gpadc","watchdog"};
        String outdir = getScriptArgs().length > 0 ? getScriptArgs()[0] : "ghidra_out/dsp";
        new File(outdir).mkdirs();
        Listing listing = currentProgram.getListing();
        FunctionManager fm = currentProgram.getFunctionManager();
        ReferenceManager refmgr = currentProgram.getReferenceManager();
        PrintWriter all = new PrintWriter(new FileWriter(outdir + "/strings_all.txt"));
        PrintWriter idx = new PrintWriter(new FileWriter(outdir + "/strings_index.txt"));
        Set<Address> funcs = new LinkedHashSet<>();
        for (Data data : listing.getDefinedData(true)) {
            if (!data.hasStringValue()) continue;
            String val;
            try { val = data.getValue().toString(); } catch (Exception e) { continue; }
            all.println(data.getAddress() + "\t" + val.replace("\n","\\n"));
            String low = val.toLowerCase();
            boolean match = false;
            for (String k : keys) if (low.contains(k.toLowerCase())) { match = true; break; }
            if (!match) continue;
            StringBuilder sb = new StringBuilder();
            sb.append("STR ").append(data.getAddress()).append(" ").append(val.replace("\n","\\n"));
            for (Reference r : refmgr.getReferencesTo(data.getAddress())) {
                Function f = fm.getFunctionContaining(r.getFromAddress());
                if (f != null) { funcs.add(f.getEntryPoint()); sb.append(" FUNC ").append(f.getEntryPoint()); }
            }
            println(sb.toString());
            idx.println(sb.toString());
        }
        all.close(); idx.close();
        PrintWriter fl = new PrintWriter(new FileWriter(outdir + "/funcs_all.txt"));
        for (Function f : fm.getFunctions(true)) {
            fl.println(f.getEntryPoint() + " " + f.getBody().getNumAddresses() + " " + f.getName());
        }
        fl.close();
        DecompInterface decomp = new DecompInterface();
        decomp.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();
        for (Address ep : funcs) {
            Function f = fm.getFunctionAt(ep);
            if (f == null) continue;
            DecompileResults res = decomp.decompileFunction(f, 90, mon);
            if (res != null && res.decompileCompleted()) {
                String path = outdir + "/F_" + ep + ".c";
                PrintWriter pw = new PrintWriter(new FileWriter(path));
                pw.println("// FUNC " + f.getName() + " @ " + ep);
                pw.println(res.getDecompiledFunction().getC());
                pw.close();
                println("WROTE " + path);
            }
        }
        println("DONE funcs=" + funcs.size());
    }
}
