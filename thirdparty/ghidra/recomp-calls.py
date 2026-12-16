#!/usr/bin/env python3
"""Cross-references from the recompiled code, where Ghidra has none.

XenonRecomp writes every guest instruction as a comment above its C++
(`// lwz r11,40(r31)`), one PPC_FUNC_IMPL per function. Read in order, those
give a call graph and the addresses code builds with lis pairs, which Ghidra
mostly does not resolve in this image.

Run ./build.sh first so build/recomp exists. Addresses are hex. Subcommands:

  callers ADDR...           the functions that call each function
  surface LO HI             functions in [LO, HI) called from outside it (a
                            library's entry points), with outside callers
  table-calls LO HI A B     indirect calls (lwz rX,OFF(rY); mtctr; bctrl) with
                            OFF in [A, B), from code outside [LO, HI); "strict"
                            ones pass rY itself as r3, as a call through a
                            table in the object does (a C++ virtual call
                            loads from the vtable, so r3 is not rY)
  uses ADDR...              functions that build each address (lis then addi,
                            ori, or a load/store displacement), such as code
                            using a string or global
"""

import argparse
import bisect
import glob
import os
import re
import sys
from collections import Counter, defaultdict

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
FUNC_RE = re.compile(r'^PPC_FUNC_IMPL\(__imp__sub_([0-9A-F]+)\)')
INSN_RE = re.compile(r'^\s*// ([a-z][a-z0-9.+-]*)\s*(.*)$')
IMPORT_RE = re.compile(r'__imp__([A-Z][A-Za-z0-9_]+)\(ctx')
DISP_RE = re.compile(r'^(r\d+),(-?\d+)\((r\d+)\)$')


def functions(recomp_dir):
    """Yields (address, instructions, imports) per function, in file order;
    instructions are (mnemonic, operands without spaces)."""
    paths = sorted(glob.glob(os.path.join(recomp_dir, 'ppc_recomp.*.cpp')))
    if not paths:
        sys.exit(f'error: no recompiled code in {recomp_dir}: run ./build.sh first')
    for path in paths:
        current, insns, imports = None, [], []
        with open(path, errors='replace') as f:
            for line in f:
                m = FUNC_RE.match(line)
                if m:
                    if current is not None:
                        yield current, insns, imports
                    current, insns, imports = int(m.group(1), 16), [], []
                    continue
                if current is None:
                    continue
                m = INSN_RE.match(line)
                if m:
                    insns.append((m.group(1), m.group(2).replace(' ', '')))
                    continue
                m = IMPORT_RE.search(line)
                if m and not m.group(1).startswith('sub_'):
                    imports.append(m.group(1))
        if current is not None:
            yield current, insns, imports


def hex_arg(text):
    return int(text, 16)


def call_graph(recomp_dir):
    """Each function's direct call targets, mapped to the function containing
    them, and its imports."""
    raw, imports = {}, {}
    for address, insns, imps in functions(recomp_dir):
        raw[address] = [int(ops, 16) for op, ops in insns if op == 'bl']
        imports[address] = imps
    starts = sorted(raw)

    def owner(target):
        i = bisect.bisect_right(starts, target) - 1
        return starts[i] if i >= 0 else target

    calls = {f: {owner(t) for t in targets} for f, targets in raw.items()}
    callers = defaultdict(set)
    for f, targets in calls.items():
        for t in targets:
            callers[t].add(f)
    return calls, callers, imports


def cmd_callers(args):
    _, callers, _ = call_graph(args.recomp)
    for target in args.addresses:
        found = sorted(callers.get(target, ()))
        print(f'{target:08X}: {len(found)} callers')
        if found:
            print('   ', ' '.join(f'{c:08X}' for c in found))


def cmd_surface(args):
    calls, callers, imports = call_graph(args.recomp)
    inside = lambda a: args.lo <= a < args.hi
    members = [f for f in calls if inside(f)]
    entries = {f: {c for c in callers.get(f, ()) if not inside(c)} for f in members}
    entries = {f: c for f, c in entries.items() if c}
    outside = set().union(*entries.values()) if entries else set()
    print(f'{len(members)} functions in range, {len(entries)} called from outside, '
          f'{len(outside)} outside callers')
    for f in sorted(entries, key=lambda f: (-len(entries[f]), f)):
        imps = ' '.join(sorted(set(imports[f])))
        print(f'  {f:08X} {len(entries[f]):4d} outside callers  {imps}'.rstrip())


def cmd_table_calls(args):
    strict, loose = Counter(), Counter()
    strict_funcs, loose_funcs = set(), set()
    for address, insns, _ in functions(args.recomp):
        if args.lo <= address < args.hi:
            continue
        for i, (op, _) in enumerate(insns):
            if op != 'bctrl':
                continue
            window = insns[max(0, i - 12):i]
            ctr = next((ops for o, ops in reversed(window) if o == 'mtctr'), None)
            if ctr is None:
                continue
            load = next(((j, ops) for j, (o, ops) in reversed(list(enumerate(window)))
                         if o == 'lwz' and ops.startswith(ctr + ',')), None)
            if load is None:
                continue
            m = DISP_RE.match(load[1])
            if not m or not args.start <= int(m.group(2)) < args.end:
                continue
            offset, base = int(m.group(2)), m.group(3)
            loose[offset] += 1
            loose_funcs.add(address)
            # r3 at the call is the table's base: it is r3 and nothing after
            # the load sets r3, or the code copies the base into r3.
            after = window[load[0] + 1:]
            sets_r3 = any(ops.startswith('r3,') for o, ops in after if o != 'mtctr')
            if (base == 'r3' and not sets_r3) or ('mr', f'r3,{base}') in after:
                strict[offset] += 1
                strict_funcs.add(address)
    print(f'strict: {sum(strict.values())} sites in {len(strict_funcs)} functions')
    print(f'loose:  {sum(loose.values())} sites in {len(loose_funcs)} functions '
          '(includes virtual calls at the same offsets)')
    for offset in sorted(loose):
        print(f'  +{offset:#06x}: {strict[offset]:4d} strict {loose[offset]:5d} loose')


def cmd_uses(args):
    wanted = set(args.addresses)
    found = defaultdict(set)
    for address, insns, _ in functions(args.recomp):
        high = {}
        for op, ops in insns:
            parts = ops.split(',')
            if op == 'lis' and len(parts) == 2:
                high[parts[0]] = (int(parts[1]) & 0xFFFF) << 16
                continue
            value = None
            if op in ('addi', 'addic') and len(parts) == 3 and parts[1] in high:
                value = (high[parts[1]] + int(parts[2])) & 0xFFFFFFFF
            elif op == 'ori' and len(parts) == 3 and parts[1] in high:
                value = high[parts[1]] | (int(parts[2]) & 0xFFFF)
            else:
                m = DISP_RE.match(ops)
                if m and m.group(3) in high:
                    value = (high[m.group(3)] + int(m.group(2))) & 0xFFFFFFFF
            if value in wanted:
                found[value].add(address)
            # A register written by anything else no longer holds its lis value
            # (approximately: the first operand is the destination).
            if parts and parts[0] in high and op not in ('stw', 'stb', 'sth', 'std', 'stfs', 'stfd'):
                del high[parts[0]]
    for target in args.addresses:
        users = sorted(found.get(target, ()))
        print(f'{target:08X}: {len(users)} functions')
        if users:
            print('   ', ' '.join(f'{u:08X}' for u in users))


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--recomp', default=os.path.join(ROOT, 'build', 'recomp'),
                        help='XenonRecomp output directory (default: build/recomp)')
    sub = parser.add_subparsers(dest='command', required=True)

    p = sub.add_parser('callers', help='the functions that call each function')
    p.add_argument('addresses', nargs='+', type=hex_arg)
    p.set_defaults(run=cmd_callers)

    p = sub.add_parser('surface', help="a range's functions called from outside it")
    p.add_argument('lo', type=hex_arg)
    p.add_argument('hi', type=hex_arg)
    p.set_defaults(run=cmd_surface)

    p = sub.add_parser('table-calls', help='indirect calls through a table at OFF in [A, B)')
    p.add_argument('lo', type=hex_arg, help='start of the range to leave out')
    p.add_argument('hi', type=hex_arg, help='end of the range to leave out')
    p.add_argument('start', type=hex_arg, help='lowest table offset')
    p.add_argument('end', type=hex_arg, help='end of the table offsets')
    p.set_defaults(run=cmd_table_calls)

    p = sub.add_parser('uses', help='functions that build each address')
    p.add_argument('addresses', nargs='+', type=hex_arg)
    p.set_defaults(run=cmd_uses)

    args = parser.parse_args()
    args.run(args)


if __name__ == '__main__':
    main()
