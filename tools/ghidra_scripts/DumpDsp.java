import ghidra.app.script.GhidraScript;
import ghidra.app.decompiler.*;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.*;
import ghidra.program.model.symbol.*;
import ghidra.util.task.ConsoleTaskMonitor;
import java.io.*;
import java.util.*;

public class DumpDsp extends GhidraScript {
    public void run() throws Exception {
        String[] keys = {"DSP_mem_Init","DSP<-ARM","ARM<-DSP","share_space","mem_interface","dsp_debug",
            "/dev/rpmsg","rpmsg","msgbox","DSP_motor","DSP_TMC","DSP_pwm","DSP_gpio","DSP_adc",
            "dictionary","send emergency_stop cmd","ServerSocket","Bind called port","Port:%d",
            "GCodeIO","GCodeDispatch","McU","MCU","Klipper","klipper","clock_sync","ClockSync",
            "DSP_SPI","DSP_I2C","DSP_counter","DSP_event","DSP_limit","DSP_single_uart",
            "printer.cfg","config_spi","config_i2c","config_adxl345","queue_step","stepper",
            "pthread_create","/dev/mem","ION","mem_align","gnerate_config_id","config_id"};
        String outdir = getScriptArgs().length > 0 ? getScriptArgs()[0] : "ghidra_out/app";
        new File(outdir).mkdirs();
        Listing listing = currentProgram.getListing();
        FunctionManager fm = currentProgram.getFunctionManager();
        ReferenceManager refmgr = currentProgram.getReferenceManager();
        Set<Address> funcs = new LinkedHashSet<>();
        PrintWriter idx = new PrintWriter(new FileWriter(outdir + "/strings_index.txt"));
        for (Data data : listing.getDefinedData(true)) {
            if (!data.hasStringValue()) continue;
            String val;
            try { val = data.getValue().toString(); } catch (Exception e) { continue; }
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
        idx.close();
        DecompInterface decomp = new DecompInterface();
        decomp.openProgram(currentProgram);
        ConsoleTaskMonitor mon = new ConsoleTaskMonitor();
        PrintWriter fidx = new PrintWriter(new FileWriter(outdir + "/funcs_index.txt"));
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
                fidx.println(ep + " " + f.getName());
                println("WROTE " + path);
            }
        }
        fidx.close();
        println("DONE functions=" + funcs.size());
    }
}
