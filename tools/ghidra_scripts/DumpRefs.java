import ghidra.app.script.GhidraScript;
import ghidra.app.decompiler.*;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.*;
import ghidra.program.model.symbol.Reference;
import ghidra.program.model.symbol.ReferenceManager;
import ghidra.util.task.ConsoleTaskMonitor;
import java.io.*;
import java.util.*;

public class DumpRefs extends GhidraScript {
    public void run() throws Exception {
        String[] keys = {"swupdate","update.swu","/bin/sh","M8080","aGVsc","0.0.0.0",
            "listen","ServerSocket","mg_http","websocket","Upgrade:","/mnt/UDISK/update",
            "/mnt/exUDISK/update","update_firmware.zip","/mnt/UDISK/update.zip","udisk start update","firmware file","miniunz","update_Pro.swu","telnet","dropbear","adbd","8888","8080","firmware_url",
            "firmware_md5","Firmware decompression","authMode","access_token","mg_http_upload"};
        String outdir = "/home/max/.t3/scratch/2026-11-27-linux-root-3d-anycubic-kobra-cfc70f3e/research/artifacts/decomp";
        new File(outdir).mkdirs();
        Listing listing = currentProgram.getListing();
        FunctionManager fm = currentProgram.getFunctionManager();
        ReferenceManager refmgr = currentProgram.getReferenceManager();
        Map<Address, String> hits = new LinkedHashMap<>();
        Set<Address> funcs = new LinkedHashSet<>();
        for (Data data : listing.getDefinedData(true)) {
            if (!data.hasStringValue()) continue;
            String val = data.getValue().toString();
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
        }
        DecompInterface decomp = new DecompInterface();
        decomp.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();
        for (Address ep : funcs) {
            Function f = fm.getFunctionAt(ep);
            if (f == null) continue;
            DecompileResults res = decomp.decompileFunction(f, 60, mon);
            if (res != null && res.decompileCompleted()) {
                String path = outdir + "/F_" + ep + ".c";
                PrintWriter pw = new PrintWriter(new FileWriter(path));
                pw.println("// FUNC " + f.getName() + " @ " + ep);
                pw.println(res.getDecompiledFunction().getC());
                pw.close();
                println("WROTE " + path);
            }
        }
        println("DONE functions=" + funcs.size());
    }
}
