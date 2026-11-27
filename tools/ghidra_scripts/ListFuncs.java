import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;
import java.io.*;
public class ListFuncs extends GhidraScript {
  public void run() throws Exception {
    String out = getScriptArgs().length>0?getScriptArgs()[0]:"/tmp/funcs.txt";
    PrintWriter pw = new PrintWriter(new FileWriter(out));
    for (Function f : currentProgram.getFunctionManager().getFunctions(true))
      pw.println(f.getEntryPoint()+" "+f.getBody().getNumAddresses()+" "+f.getName());
    pw.close();
    println("WROTE "+out);
  }
}
