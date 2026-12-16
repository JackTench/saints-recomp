// Decompiles functions and writes the C to a file, for reading outside Ghidra.
//
// Script arguments: <output file> <address>... (hex, with or without 0x). An
// address inside a function decompiles that function.
//
// Run with thirdparty/ghidra/run-script.sh Decompile.java out.c 825DAB58 ...
//@category Xbox360

import java.io.FileWriter;
import java.io.PrintWriter;

import ghidra.app.decompiler.DecompInterface;
import ghidra.app.decompiler.DecompileResults;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;

public class Decompile extends GhidraScript {
    private static final int TIMEOUT_SECONDS = 120;

    @Override
    public void run() throws Exception {
        String[] args = getScriptArgs();
        if (args.length < 2) {
            printerr("usage: Decompile.java <output file> <address>...");
            return;
        }
        DecompInterface decompiler = new DecompInterface();
        decompiler.openProgram(currentProgram);
        int done = 0;
        try (PrintWriter out = new PrintWriter(new FileWriter(args[0]))) {
            for (int i = 1; i < args.length; i++) {
                String text = args[i].replaceFirst("^0[xX]", "");
                Address address = toAddr(Long.parseLong(text, 16));
                Function function = getFunctionContaining(address);
                if (function == null) {
                    out.println("// no function at " + address);
                    println("no function at " + address);
                    continue;
                }
                DecompileResults result =
                    decompiler.decompileFunction(function, TIMEOUT_SECONDS, monitor);
                out.println("// ===== " + function.getName() + " @ " + function.getEntryPoint()
                    + ", " + function.getBody().getNumAddresses() + " bytes");
                if (result.decompileCompleted()) {
                    out.println(result.getDecompiledFunction().getC());
                    done++;
                } else {
                    out.println("// decompilation failed: " + result.getErrorMessage());
                    println("failed at " + address + ": " + result.getErrorMessage());
                }
            }
        } finally {
            decompiler.dispose();
        }
        println("decompiled " + done + " of " + (args.length - 1) + " to " + args[0]);
    }
}
