// Prepares a raw import of an unpacked Xbox 360 image (default.pe loaded at its
// image base) before auto-analysis runs:
//   - splits the single raw memory block into the PE sections, with names and
//     permissions from the section headers
//   - marks the entry point
//   - disassembles and creates a function at every .pdata entry
//   - labels import slots and turns import thunks into thunks of external
//     functions (named <library>_<ordinal>), read from `xex-unpacker --imports`
//
// Script argument (optional): path to the saved `xex-unpacker --info --imports`
// output. Without it, imports are skipped.
//
// Run by thirdparty/ghidra/import.sh as a -preScript; it can also be run by hand from
// the Script Manager on a fresh, unanalysed raw import.
//@category Xbox360

import java.io.BufferedReader;
import java.io.FileReader;
import java.util.ArrayList;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

import ghidra.app.cmd.disassemble.DisassembleCommand;
import ghidra.app.cmd.function.CreateFunctionCmd;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.address.AddressSet;
import ghidra.program.model.data.DWordDataType;
import ghidra.program.model.data.PointerDataType;
import ghidra.program.model.listing.Function;
import ghidra.program.model.mem.Memory;
import ghidra.program.model.mem.MemoryBlock;
import ghidra.program.model.symbol.ExternalLocation;
import ghidra.program.model.symbol.ExternalManager;
import ghidra.program.model.symbol.SourceType;

public class XenonSetup extends GhidraScript {

    private static final int SCN_EXECUTE = 0x20000000;
    private static final int SCN_READ = 0x40000000;
    private static final int SCN_WRITE = 0x80000000;

    private static final int PPC_NOP = 0x60000000;

    private static class Section {
        String name;
        long start;  // absolute address
        int characteristics;
    }

    private long base;

    @Override
    protected void run() throws Exception {
        Memory mem = currentProgram.getMemory();
        // The raw binary loader places the block at its base address but leaves the
        // program's image base at 0, so take the base from the loaded memory.
        base = mem.getMinAddress().getOffset();

        // PE headers are little-endian; the program is big-endian, so decode by hand.
        if (le16(0) != 0x5A4D) {
            throw new IllegalStateException("No MZ header at the image base: import default.pe as Raw Binary at its image base");
        }
        int pe = le32(0x3C);
        if (le32(pe) != 0x00004550) throw new IllegalStateException("No PE signature");
        int machine = le16(pe + 4);
        int numSections = le16(pe + 6);
        int optSize = le16(pe + 20);
        int opt = pe + 24;
        long entry = base + (le32(opt + 16) & 0xFFFFFFFFL);
        if (machine != 0x01F2) printerr(String.format("Unexpected PE machine 0x%04X (expected 0x01F2, PowerPC BE)", machine));

        List<Section> sections = new ArrayList<>();
        int sh = opt + optSize;
        for (int i = 0; i < numSections; i++, sh += 40) {
            Section s = new Section();
            StringBuilder n = new StringBuilder();
            for (int c = 0; c < 8; c++) {
                int b = getByte(toAddr(base + sh + c)) & 0xFF;
                if (b == 0) break;
                n.append((char) b);
            }
            s.name = n.toString();
            s.start = base + (le32(sh + 12) & 0xFFFFFFFFL);
            s.characteristics = le32(sh + 36);
            sections.add(s);
        }
        sections.sort((a, b) -> Long.compare(a.start, b.start));

        splitSections(mem, sections);

        createLabel(toAddr(entry), "xstart", true);
        addEntryPoint(toAddr(entry));
        println(String.format("Entry point: 0x%08X", entry));

        // The register save/restore helpers are runs of entry points that fall
        // into each other and share one blr. Ghidra's "Discovered" non-returning
        // analysis decides every entry but the last never returns, which cuts
        // off each caller (most functions with a frame) right after the call.
        // The helpers are marked returning below; the analyzer is switched off so
        // it cannot undo that or make the same mistake elsewhere.
        setAnalysisOption(currentProgram, "Non-Returning Functions - Discovered", "false");
        createRegisterHelpers(mem);

        // Imports first: the thunks must be patched before disassembly reaches them.
        String[] args = getScriptArgs();
        if (args.length > 0) applyImports(args[0]);
        else println("No imports listing given: skipping import labels");

        Section pdata = sections.stream().filter(s -> s.name.equals(".pdata")).findFirst().orElse(null);
        if (pdata != null) createPdataFunctions(mem.getBlock(toAddr(pdata.start)));
        else printerr("No .pdata section: functions will only be found by analysis");

        createJmpFunctions(mem);
        markNoReturnCalls(mem);
    }

    // With the "Discovered" analysis off, mark a function non-returning when some
    // call to it is followed directly by zero padding (the compiler emits nothing
    // after a call that cannot return, e.g. exit or a fatal error handler).
    private void markNoReturnCalls(Memory mem) throws Exception {
        java.util.TreeSet<Long> targets = new java.util.TreeSet<>();
        for (MemoryBlock b : mem.getBlocks()) {
            if (!b.isExecute()) continue;
            byte[] code = new byte[(int) b.getSize()];
            b.getBytes(b.getStart(), code);
            for (int off = 0; off + 8 <= code.length; off += 4) {
                int w = be32(code, off);
                if (w >>> 26 != 18 || (w & 3) != 1 || be32(code, off + 4) != 0) continue;  // bl, then 0
                int li = w & 0x03FFFFFC;
                if ((li & 0x02000000) != 0) li -= 0x04000000;
                targets.add((b.getStart().getOffset() + off + li) & 0xFFFFFFFFL);
            }
        }
        for (long t : targets) {
            Function f = getFunctionAt(toAddr(t));
            if (f == null) {  // a leaf: no .pdata entry
                disassemble(toAddr(t));
                f = createFunction(toAddr(t), null);
            }
            if (f == null) {
                printerr(String.format("No function at non-returning call target 0x%08X", t));
                continue;
            }
            f.setNoReturn(true);
            println(String.format("Non-returning: %s at 0x%08X", f.getName(), t));
        }
    }

    private void splitSections(Memory mem, List<Section> sections) throws Exception {
        // Block boundaries: the header, then one block per section running up to
        // the next section (padding included).
        for (Section s : sections) {
            if (s.start <= base) continue;
            Address a = toAddr(s.start);
            MemoryBlock b = mem.getBlock(a);
            if (b == null) {
                printerr(String.format("Section %s at 0x%08X is outside the image", s.name, s.start));
                continue;
            }
            if (!b.getStart().equals(a)) mem.split(b, a);
        }
        MemoryBlock header = mem.getBlock(toAddr(base));
        header.setName("HEADER");
        header.setPermissions(true, false, false);
        for (Section s : sections) {
            MemoryBlock b = mem.getBlock(toAddr(s.start));
            if (b == null) continue;
            int c = s.characteristics;
            b.setName(s.name);
            b.setPermissions((c & SCN_READ) != 0, (c & SCN_WRITE) != 0, (c & SCN_EXECUTE) != 0);
            println(String.format("Block %-8s 0x%08X-0x%08X %s%s%s", s.name, b.getStart().getOffset(),
                b.getEnd().getOffset(), b.isRead() ? "r" : "-", b.isWrite() ? "w" : "-", b.isExecute() ? "x" : "-"));
        }
    }

    // Compiler register save/restore helpers. Each family is one run of code with
    // an entry point per register, e.g. __savegprlr_29 saves r29-r31 and LR:
    //   GPR  std/ld rN,-0x98+8*(N-14)(r1), N = 14..31, then lr save/restore, blr
    //   FPR  stfd/lfd fN,-0x90+8*(N-14)(r12), N = 14..31, then blr
    //   VMX  li r11,-0x120+0x10*(N-14); stvx/lvx vN,r11,r12, N = 14..31, then blr
    //   VMX128 (directly after the VMX run) li r11,-0x400+0x10*(N-64);
    //        stvx128/lvx128 vN,r11,r12, N = 64..127, then blr
    private static final int BLR = 0x4E800020;

    private interface Encoder { int word(int reg); }

    private void createRegisterHelpers(Memory mem) throws Exception {
        Encoder std = n -> 0xF8000000 | n << 21 | 1 << 16 | ((-0x98 + 8 * (n - 14)) & 0xFFFC);
        Encoder ld = n -> 0xE8000000 | n << 21 | 1 << 16 | ((-0x98 + 8 * (n - 14)) & 0xFFFC);
        Encoder stfd = n -> 0xD8000000 | n << 21 | 12 << 16 | ((-0x90 + 8 * (n - 14)) & 0xFFFF);
        Encoder lfd = n -> 0xC8000000 | n << 21 | 12 << 16 | ((-0x90 + 8 * (n - 14)) & 0xFFFF);
        Encoder stvx = n -> 0x7C0001CE | n << 21 | 11 << 16 | 12 << 11;
        Encoder lvx = n -> 0x7C0000CE | n << 21 | 11 << 16 | 12 << 11;

        int found = 0;
        for (MemoryBlock b : mem.getBlocks()) {
            if (!b.isExecute()) continue;
            byte[] code = new byte[(int) b.getSize()];
            b.getBytes(b.getStart(), code);
            long start = b.getStart().getOffset();
            for (int off = 0; off + 4 <= code.length; off += 4) {
                found += tryFamily(code, start, off, "__savegprlr_", std, 4, 3);
                found += tryFamily(code, start, off, "__restgprlr_", ld, 4, 4);
                found += tryFamily(code, start, off, "__savefpr_", stfd, 4, 1);
                found += tryFamily(code, start, off, "__restfpr_", lfd, 4, 1);
                found += tryVmx(code, start, off, "__savevmx_", stvx);
                found += tryVmx(code, start, off, "__restvmx_", lvx);
            }
        }
        if (found != 8) printerr("Found " + found + " register helper families, expected 8; check the patterns");
    }

    private static int be32(byte[] c, int off) {
        if (off < 0 || off + 4 > c.length) return 0;
        return (c[off] & 0xFF) << 24 | (c[off + 1] & 0xFF) << 16 | (c[off + 2] & 0xFF) << 8 | (c[off + 3] & 0xFF);
    }

    // A GPR or FPR family: 18 consecutive words, then a blr within maxTail words.
    private int tryFamily(byte[] c, long start, int off, String name, Encoder e, int stride, int maxTail) throws Exception {
        for (int n = 14; n < 32; n++) if (be32(c, off + (n - 14) * stride) != e.word(n)) return 0;
        int last = off + 18 * stride;
        for (int t = 0; t < maxTail; t++) {
            if (be32(c, last + 4 * t) == BLR) {
                makeHelpers(start + off, name, 14, 18, stride, start + last + 4 * t);
                return 1;
            }
        }
        return 0;
    }

    // A VMX family (v14-v31), and the VMX128 family (v64-v127) that follows it.
    private int tryVmx(byte[] c, long start, int off, String name, Encoder e) throws Exception {
        for (int n = 14; n < 32; n++) {
            int at = off + (n - 14) * 8;
            if (be32(c, at) != (0x39600000 | ((-0x120 + 0x10 * (n - 14)) & 0xFFFF))) return 0;
            if (be32(c, at + 4) != e.word(n)) return 0;
        }
        int blr = off + 18 * 8;
        if (be32(c, blr) != BLR) return 0;
        makeHelpers(start + off, name, 14, 18, 8, start + blr);

        int off128 = blr + 4;
        for (int n = 64; n < 128; n++) {
            int at = off128 + (n - 64) * 8;
            if (be32(c, at) != (0x39600000 | ((-0x400 + 0x10 * (n - 64)) & 0xFFFF))) return 1;
            if (be32(c, at + 4) >>> 26 != 4) return 1;  // VMX128 store/load: primary opcode 4
        }
        int blr128 = off128 + 64 * 8;
        if (be32(c, blr128) != BLR) return 1;
        makeHelpers(start + off128, name, 64, 64, 8, start + blr128);
        return 2;
    }

    // One function per entry point, each covering its own slice; the last slice
    // runs to the shared blr. All are marked as returning.
    private void makeHelpers(long base, String name, int firstReg, int count, int stride, long blr) throws Exception {
        println(String.format("Helper %s%d at 0x%08X (%d entries, blr at 0x%08X)", name, firstReg, base, count, blr));
        for (int i = 0; i < count; i++) {
            Address a = toAddr(base + (long) i * stride);
            Address end = i == count - 1 ? toAddr(blr + 3) : toAddr(base + (long) (i + 1) * stride - 1);
            AddressSet body = new AddressSet(a, end);
            new DisassembleCommand(a, body, true).applyTo(currentProgram, monitor);
            String fn = name + (firstReg + i);
            Function f = getFunctionAt(a);
            if (f == null) {
                new CreateFunctionCmd(fn, a, body, SourceType.USER_DEFINED).applyTo(currentProgram, monitor);
                f = getFunctionAt(a);
            } else {
                f.setName(fn, SourceType.USER_DEFINED);
            }
            if (f == null) {
                printerr("Could not create helper " + fn);
                continue;
            }
            f.setNoReturn(false);
        }
    }

    // Xbox 360 .pdata: 8-byte big-endian entries { BeginAddress, Data } where Data
    // packs PrologLength:8 | FunctionLength:22 (in instructions) | 32bit:1 | Exception:1,
    // least significant bits first. Leaf functions without a frame usually have
    // no entry; auto-analysis finds those from call references.
    private void createPdataFunctions(MemoryBlock block) throws Exception {
        AddressSet entries = new AddressSet();
        long start = block.getStart().getOffset();
        long end = block.getEnd().getOffset();
        for (long p = start; p + 8 <= end + 1; p += 8) {
            long begin = getInt(toAddr(p)) & 0xFFFFFFFFL;
            int data = getInt(toAddr(p + 4));
            if (begin == 0) continue;
            long len = ((data >>> 8) & 0x3FFFFF) * 4L;
            Address a = toAddr(begin);
            MemoryBlock target = currentProgram.getMemory().getBlock(a);
            if (target == null || !target.isExecute()) continue;
            entries.add(a);
        }
        createData(toAddr(start), new DWordDataType());  // anchor so the table is visible
        println(String.format("Disassembling %d .pdata functions", entries.getNumAddresses()));
        // Unrestricted, so flow also reaches leaf functions (which have no .pdata
        // entry) through their calls. Auto-analysis creates functions at call
        // targets but, with the non-returning analysis off, does not disassemble them.
        DisassembleCommand dis = new DisassembleCommand(entries, null, true);
        dis.applyTo(currentProgram, monitor);
        CreateFunctionCmd fn = new CreateFunctionCmd(entries, SourceType.IMPORTED);
        fn.applyTo(currentProgram, monitor);
    }

    // setjmp and longjmp, found by the jmp_buf layout they share: f14-f31 at
    // 0x00-0x88, r1 at 0x90, r13-r31 at 0x98-0x128, CR at 0x130, LR at 0x134.
    // setjmp stores f14-f31 through r3; longjmp loads them through a copy of r3.
    // setjmp is a leaf (no .pdata entry), so its start is found by walking back
    // over its preamble to the padding or blr before it.
    private void createJmpFunctions(Memory mem) throws Exception {
        List<Long> stores = new ArrayList<>(), loads = new ArrayList<>();
        for (MemoryBlock b : mem.getBlocks()) {
            if (!b.isExecute()) continue;
            byte[] code = new byte[(int) b.getSize()];
            b.getBytes(b.getStart(), code);
            for (int off = 0; off + 18 * 4 <= code.length; off += 4) {
                int first = be32(code, off);
                int op = first >>> 26, ra = (first >>> 16) & 31;
                if ((op != 54 && op != 50) || ((first >>> 21) & 31) != 14 || (first & 0xFFFF) != 0) continue;
                boolean run = true;
                for (int n = 15; n < 32 && run; n++) {
                    run = be32(code, off + (n - 14) * 4) == (op << 26 | n << 21 | ra << 16 | 8 * (n - 14));
                }
                if (!run) continue;
                long at = b.getStart().getOffset() + off;
                if (op == 54 && ra == 3) {
                    int s = off;
                    for (int k = 0; k < 8 && s >= 4 && be32(code, s - 4) != 0 && be32(code, s - 4) != BLR; k++) s -= 4;
                    stores.add(b.getStart().getOffset() + s);
                } else if (op == 50) {
                    loads.add(at);
                }
            }
        }
        if (stores.size() != 1 || loads.size() != 1) {
            printerr("setjmp/longjmp not identified: " + stores.size() + " store runs, " + loads.size() + " load runs");
            return;
        }
        Address setjmp = toAddr(stores.get(0));
        disassemble(setjmp);
        Function sj = getFunctionAt(setjmp);
        if (sj == null) sj = createFunction(setjmp, "setjmp");
        if (sj != null) sj.setName("setjmp", SourceType.USER_DEFINED);

        Function lj = getFunctionContaining(toAddr(loads.get(0)));
        if (lj != null) {
            lj.setName("longjmp", SourceType.USER_DEFINED);
            lj.setNoReturn(true);
        }
        println(String.format("setjmp at %s, longjmp at %s", setjmp,
            lj == null ? "? (no function contains " + toAddr(loads.get(0)) + ")" : lj.getEntryPoint()));
    }

    // Lines of `xex-unpacker --imports`: "<library> 0x<ordinal> 0x<address> <type>".
    private void applyImports(String path) throws Exception {
        Pattern line = Pattern.compile("^(\\S+)\\s+0x([0-9A-Fa-f]{4})\\s+0x([0-9A-Fa-f]{8})\\s+(variable|function thunk)\\s*$");
        ExternalManager ext = currentProgram.getExternalManager();
        int slots = 0, thunks = 0;
        try (BufferedReader r = new BufferedReader(new FileReader(path))) {
            String s;
            while ((s = r.readLine()) != null) {
                Matcher m = line.matcher(s);
                if (!m.matches()) continue;
                String lib = m.group(1);
                String name = lib.replaceAll("\\.(exe|xex)$", "") + "_" + m.group(2).toUpperCase();
                Address a = toAddr(Long.parseLong(m.group(3), 16));
                if (m.group(4).equals("variable")) {
                    // Import table slot: the loader writes the export's address here.
                    clearListing(a, a.add(3));
                    createData(a, new PointerDataType());
                    createLabel(a, "__imp_" + name, true);
                    slots++;
                } else {
                    // Thunk: { record, record, mtctr r11, bctr }. The two record words
                    // are not instructions until the loader patches them, so replace
                    // them with nops here (this database only) to let it disassemble.
                    clearListing(a, a.add(15));
                    setInt(a, PPC_NOP);
                    setInt(a.add(4), PPC_NOP);
                    disassemble(a);
                    Function f = createFunction(a, name);
                    if (f == null) f = getFunctionAt(a);
                    if (f == null) {
                        printerr("Could not create thunk function " + name);
                        continue;
                    }
                    ExternalLocation loc = ext.getUniqueExternalLocation(lib, name);
                    if (loc == null) loc = ext.addExtFunction(lib, name, null, SourceType.IMPORTED);
                    f.setThunkedFunction(loc.getFunction());
                    thunks++;
                }
            }
        }
        println(String.format("Imports: %d slots, %d thunks", slots, thunks));
    }

    private int le16(long off) throws Exception {
        return (getByte(toAddr(base + off)) & 0xFF) | (getByte(toAddr(base + off + 1)) & 0xFF) << 8;
    }

    private int le32(long off) throws Exception {
        return le16(off) | le16(off + 2) << 16;
    }
}
