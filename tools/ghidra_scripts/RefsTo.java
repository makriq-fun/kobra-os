import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.*;
import ghidra.program.model.symbol.*;
import java.util.*;
public class RefsTo extends GhidraScript {
  public void run() throws Exception {
    FunctionManager fm = currentProgram.getFunctionManager();
    ReferenceManager rm = currentProgram.getReferenceManager();
    for (int i=0;i<getScriptArgs().length;i++) {
      long v=Long.parseLong(getScriptArgs()[i].replace("0x",""),16);
      Address a=toAddr(v);
      println("TARGET "+a);
      for (Reference r: rm.getReferencesTo(a)) {
        Function f=fm.getFunctionContaining(r.getFromAddress());
        println("  REF "+r.getFromAddress()+" type="+r.getReferenceType()+" func="+(f==null?"?":f.getEntryPoint()+" "+f.getName()));
      }
    }
  }
}
