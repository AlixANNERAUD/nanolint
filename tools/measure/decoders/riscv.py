"""RISC-V, from the text of `objdump -M no-aliases,numeric`."""

import re

from model import Expected, number, signed

STACK_POINTER = 2
CALL = {1, 5, 6, 7, *range(10, 18), *range(28, 32)}
BRANCHES = {"beq", "bne", "blt", "bge", "bltu", "bgeu", "c.beqz", "c.bnez"}
STORES = {"sb", "sh", "sw", "fsh", "fsw", "fsd", "fsq", "c.sb", "c.sh", "c.sw", "c.swsp"}
STORES |= {"c.fsw", "c.fsd", "c.fswsp", "c.fsdsp"}
LOADS = {"lb", "lh", "lw", "lbu", "lhu", "flh", "flw", "fld", "flq", "c.lbu", "c.lhu"}
LOADS |= {"c.lh", "c.lw", "c.lwsp", "c.flw", "c.fld", "c.flwsp", "c.fldsp"}
MEMORY = re.compile(r"(-?\d*)\(x(\d+)\)")


def ignored(mnemonic, rest, data):
    if re.fullmatch(r"c\.s(ll|rl|ra)i(64)?", mnemonic):
        # Reserved: a shift by zero, or by 32 or more.
        return mnemonic.endswith("64") or number(rest.split(",")[1]) >= 32
    if mnemonic in ("slli", "srli", "srai") and number(rest.split(",")[2].split()[0]) >= 32:
        # Reserved for 64 bits.
        return True
    if mnemonic.startswith(("cm.push", "cm.pop")) and int(data[0], 16) < 4:
        # Reserved: a register list below four.
        return True
    return mnemonic.startswith(".")


def stem(mnemonic):
    return mnemonic


def core(text):
    found = re.fullmatch(r"x(\d+)", text)
    return int(found[1]) if found else None


def expect(address, mnemonic, operands, conditional):
    expected = describe(address, mnemonic, operands)
    # Register zero does not change.
    expected.writes.discard(0)
    expected.values.pop(0, None)
    return expected


def add(target, source, value):
    if source == 0:
        return {target: ("set", value & 0xFFFFFFFF)}
    return {target: ("add", source, value)}


def register_list(text):
    registers = set()
    for part in text.strip("{}").split(","):
        first, _, last = part.strip().partition("-")
        registers |= set(range(int(first[1:]), int((last or first)[1:]) + 1))
    return registers


def stack_block(mnemonic, operands):
    """The instructions of Zcmp that save and restore registers."""
    listed, _, amount = operands.rpartition(",")
    values = {STACK_POINTER: ("add", STACK_POINTER, number(amount))}
    if mnemonic == "cm.push":
        return Expected(values=values)
    writes = register_list(listed)
    if mnemonic == "cm.pop":
        return Expected(writes, values)
    if mnemonic == "cm.popretz":
        # The value of `a0` does not matter at a return.
        writes = writes | {10}
    return Expected(writes, values, ("return",))


def jump(base, offset):
    if (base, offset) == (1, 0):
        return ("return",)
    return ("jump-register", base, offset, -1)


def describe(address, mnemonic, operands):
    if mnemonic.startswith(("cm.push", "cm.pop")):
        return stack_block(mnemonic, operands)
    fields = [field.strip() for field in operands.split(" #")[0].split(",")]
    base = mnemonic.split(".")[0]
    registers = [core(field) for field in fields]
    first = registers[0]

    if mnemonic in BRANCHES:
        return Expected(flow=("branch", int(fields[-1].split()[0], 16)))
    if mnemonic in ("jal", "c.jal", "c.j"):
        target = int(fields[-1].split()[0], 16)
        link = {"jal": first, "c.jal": 1, "c.j": 0}[mnemonic]
        if link == 0:
            return Expected(flow=("jump", target, -1))
        if link == 1:
            return Expected(set(CALL), flow=("call", target))
        return Expected(flow=("jump", target, link))
    if mnemonic in ("jalr", "c.jr", "c.jalr"):
        link = {"jalr": first, "c.jr": 0, "c.jalr": 1}[mnemonic]
        source, offset = (registers[-1], 0)
        if found := MEMORY.fullmatch(fields[-1]):
            source, offset = int(found[2]), int(found[1] or 0)
        if link == 0:
            return Expected(flow=jump(source, offset))
        if link == 1:
            return Expected(set(CALL), flow=("call-register", source, offset))
        return Expected(flow=("jump-register", source, offset, link))
    if mnemonic == "cm.jt":
        return Expected(flow=("jump-unknown",))
    if mnemonic == "cm.jalt":
        return Expected(set(CALL), flow=("call-unknown",))
    if mnemonic == "cm.mva01s":
        return Expected({10, 11})
    if mnemonic == "cm.mvsa01":
        return Expected(set(registers))
    if mnemonic in ("mret", "sret", "mnret", "dret"):
        return Expected(flow=("return",))
    if mnemonic in ("unimp", "c.unimp"):
        return Expected(flow=("stop",))
    if mnemonic == "ecall":
        return Expected(set(CALL))

    if mnemonic in STORES or mnemonic in LOADS:
        write = mnemonic in STORES
        found = MEMORY.fullmatch(fields[1])
        memory = ("access", int(found[2]), int(found[1] or 0), int(write))
        writes = set() if write or first is None else {first}
        return Expected(writes, memory=memory)
    if base.startswith("amo") or base in ("lr", "sc"):
        found = MEMORY.fullmatch(fields[-1])
        memory = ("access", int(found[2]), 0, int(base != "lr"))
        writes = {first}
        if mnemonic.startswith("amocas.d"):
            # A pair of registers.
            writes = {first, first + 1} if first else set()
        return Expected(writes, memory=memory)
    if re.fullmatch(r"v[ls](\d+r\w*|e\d+\w*|m|seg\d+e\d+\w*|[ls]e\w+|[ls]seg\w+|[uo]x\w+)", base):
        found = re.search(r"\(x(\d+)\)", operands)
        unit = re.fullmatch(r"v[ls](\d+r\w*|e\d+(ff)?|m|seg\d+e\d+(ff)?)", base)
        memory = ("access", int(found[1]), 0, int(base[1] == "s")) if unit else None
        return Expected(memory=memory)

    if mnemonic in ("lui", "c.lui"):
        value = number(fields[1]) << 12
        return Expected(values={first: ("set", value & 0xFFFFFFFF)})
    if mnemonic == "auipc":
        value = address + (number(fields[1]) << 12)
        return Expected(values={first: ("set", value & 0xFFFFFFFF)})
    if mnemonic == "c.li":
        return Expected(values={first: ("set", number(fields[1]) & 0xFFFFFFFF)})
    if mnemonic in ("addi", "c.addi4spn"):
        return Expected(values=add(first, registers[1], number(fields[2])))
    if mnemonic in ("c.addi", "c.addi16sp"):
        return Expected(values=add(first, first, number(fields[1])))
    if mnemonic == "c.mv":
        return Expected(values=add(first, registers[1], 0))
    if mnemonic in ("add", "sub"):
        value = ("sum", registers[1], registers[2], 0, int(mnemonic == "sub"))
        return Expected(values={first: value})
    if mnemonic == "c.add":
        return Expected(values={first: ("sum", first, registers[1], 0, 0)})
    if mnemonic in ("slli", "c.slli"):
        source = registers[1] if mnemonic == "slli" else first
        return Expected(values={first: ("shift", source, number(fields[-1]))})
    if mnemonic in ("andi", "c.andi"):
        source = registers[1] if mnemonic == "andi" else first
        value = -signed(number(fields[-1]))
        if value > 0 and value & (value - 1) == 0:
            return Expected(values={first: ("align", source, value)})
        return Expected({first})
    if found := re.fullmatch(r"sh([123])add", mnemonic):
        value = ("sum", registers[2], registers[1], int(found[1]), 0)
        return Expected(values={first: value})

    none = ("fence", "cbo", "prefetch", "sfence", "hfence", "sinval", "hinval", "wfi")
    none += ("c.nop", "nop", "wrs", "hsv", "c.mop", "pause")
    if mnemonic in ("ebreak", "c.ebreak"):
        return Expected(flow=("break",))
    if mnemonic.startswith(none):
        return Expected()
    # The first operand is the destination: a core register or an other one.
    return Expected(set() if first is None else {first})
