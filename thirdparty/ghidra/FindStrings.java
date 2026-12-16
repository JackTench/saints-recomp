// Lists the strings in the image that contain some text, with their addresses
// and any references Ghidra knows to them.
//
// Script argument: the text to look for (case-sensitive).
//
// A string's start is found by backing up over printable bytes, so bytes before
// it that happen to be printable become part of it (and its references, which
// are to the true start, are then not found). Ghidra also misses some references
// where code builds the address with lis/addi pairs. For either, run
// `thirdparty/ghidra/recomp-calls.py uses <address>` on the true start.
//
// Run with thirdparty/ghidra/run-script.sh FindStrings.java D3D
//@category Xbox360

import java.nio.charset.StandardCharsets;
import java.util.HashSet;
import java.util.Set;

import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;
import ghidra.program.model.mem.Memory;
import ghidra.program.model.mem.MemoryAccessException;
import ghidra.program.model.symbol.Reference;

public class FindStrings extends GhidraScript {
    private static final int MAX_LENGTH = 200;

    @Override
    public void run() throws Exception {
        String[] args = getScriptArgs();
        if (args.length != 1 || args[0].isEmpty()) {
            printerr("usage: FindStrings.java <text>");
            return;
        }
        byte[] pattern = args[0].getBytes(StandardCharsets.US_ASCII);
        Memory memory = currentProgram.getMemory();
        Set<Address> seen = new HashSet<>();
        Address at = currentProgram.getMinAddress();
        while ((at = memory.findBytes(at, pattern, null, true, monitor)) != null) {
            Address start = stringStart(memory, at);
            if (seen.add(start)) {
                StringBuilder refs = new StringBuilder();
                for (Reference ref : getReferencesTo(start)) {
                    Function function = getFunctionContaining(ref.getFromAddress());
                    refs.append(' ').append(ref.getFromAddress());
                    if (function != null) {
                        refs.append(" (in ").append(function.getEntryPoint()).append(')');
                    }
                }
                println(start + " \"" + readString(memory, start) + "\""
                    + (refs.length() > 0 ? " <-" + refs : ""));
            }
            at = at.add(1);
        }
    }

    private static boolean printable(byte b) {
        return b >= 0x20 && b <= 0x7e;
    }

    /** The start of the printable run that `at` is in. */
    private static Address stringStart(Memory memory, Address at) {
        Address start = at;
        try {
            while (printable(memory.getByte(start.subtract(1)))) {
                start = start.subtract(1);
            }
        } catch (MemoryAccessException | RuntimeException e) {
            // The start of memory, or of a block.
        }
        return start;
    }

    private static String readString(Memory memory, Address start) {
        StringBuilder text = new StringBuilder();
        try {
            Address at = start;
            for (int i = 0; i < MAX_LENGTH; i++) {
                byte b = memory.getByte(at);
                if (!printable(b)) {
                    break;
                }
                text.append((char) b);
                at = at.add(1);
            }
        } catch (MemoryAccessException | RuntimeException e) {
            // The end of a block.
        }
        return text.toString();
    }
}
