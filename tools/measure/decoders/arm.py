"""Arm Thumb, from the text of objdump."""

import re

from model import Expected, number

STACK_POINTER = 13
LR = 14
PC = 15
CALL = {0, 1, 2, 3, 12, 14}
NAMES = {f"r{index}": index for index in range(16)}
NAMES |= {"sl": 10, "fp": 11, "ip": 12, "sp": 13, "lr": 14, "pc": 15}
CONDITIONS = "eq|ne|cs|cc|mi|pl|vs|vc|hi|ls|ge|lt|gt|le"
PAIRS = """
    smull umull smlal umlal umaal smlald smlaldx smlsld smlsldx smlalbb smlalbt
    smlaltb smlaltt asrl lsll lsrl sqrshrl sqshll srshrl uqrshll uqshll urshrl
""".split()
NOTHING = """
    cmp cmn tst teq nop yield wfe wfi sev sevl dbg csdb esb pssbb ssbb dsb dmb isb
    hlt pld pldw pli clrex sg cpsie cpsid setend mcr mcr2 mcrr mcrr2 cdp cdp2
    aut autg bti lctp smc hvc tsb dcps1 dcps2 dcps3 tbegin bfcsel
""".split()

# One example of each group of 32-bit instructions. The sample changes some of
# their bits.
SEEDS = """
    b.w .+0x1234
    beq.w .+0x1234
    bl .-0x12344
    le lr, .-0x20
    le .-0x20
    letp lr, .-0x20
    wls lr, r3, .+0x20
    wlstp.32 lr, r3, .+0x20
    dls lr, r5
    dlstp.16 lr, r5
    lctp
    msr msp, r1
    msr psp, r1
    msr control, r1
    msr basepri, r1
    msr msplim, r1
    mrs r1, msp
    mrs r1, primask
    udf.w #1
    dsb sy
    isb sy
    clrex
    pac r12, lr, sp
    pacbti r12, lr, sp
    aut r12, lr, sp
    bti
    pacg r3, r4, r5
    autg r3, r4, r5
    bxaut r3, r4, r5
    csel r1, r2, r3, eq
    cset r1, eq
    csetm r1, eq
    cinc r1, r2, eq
    csneg r1, r2, r3, ne
    lsll r2, r3, #5
    lsrl r2, r3, #5
    asrl r2, r3, #5
    lsll r2, r3, r4
    asrl r2, r3, r4
    uqrshll r2, r3, #48, r5
    sqrshrl r2, r3, #64, r5
    uqshll r2, r3, #5
    sqshl r2, #5
    urshr r2, #5
    uqrshl r2, r4
    clrm {r0, r1, r4, r12, lr}
    ldmia.w r3!, {r4, r5, r8}
    ldmdb r3!, {r4, r5, r8}
    .inst.w 0xe91ba810 @ ldmdb fp, {r4, fp, sp, pc}
    stmia.w r3!, {r4, r5, r8}
    stmdb sp!, {r4, r5, r8, lr}
    ldmia.w sp!, {r4, r5, r8, pc}
    ldrd r2, r3, [pc, #16]
    ldrd r2, r3, [r4, #-16]!
    strd r2, r3, [sp, #-16]!
    ldrd r2, r3, [sp], #16
    strd r2, r3, [r4, #16]
    ldrex r2, [r3, #16]
    strex r1, r2, [r3, #16]
    ldrexb r2, [r3]
    strexh r1, r2, [r3]
    ldaex r2, [r3]
    stlex r1, r2, [r3]
    ldaexb r2, [r3]
    lda r2, [r3]
    stl r2, [r3]
    ldab r2, [r3]
    stlh r2, [r3]
    tbb [pc, r3]
    tbh [pc, r3, lsl #1]
    tt r1, r2
    sg
    ldr.w r2, [pc, #100]
    ldrb.w r2, [pc, #-100]
    ldrsh.w r2, [pc, #100]
    ldr.w pc, [pc, #0]
    ldr.w pc, [sp], #4
    ldr.w pc, [r3, r2, lsl #2]
    ldr.w sp, [r3, #8]
    str.w r2, [sp, #-4]!
    ldr.w r2, [r3], #4
    ldrb.w r2, [r3, #-4]!
    ldrsb.w r2, [r3, #400]
    strh.w r2, [r3, r4, lsl #1]
    ldrt r2, [r3, #4]
    pld [r3, #4]
    pli [pc, #4]
    movw r2, #0x1234
    movt r2, #0x1234
    mov.w r2, #0x00ff00ff
    mvn.w r2, #0x00ff0000
    add.w sp, sp, #0x1000
    sub.w sp, sp, #0x1000
    addw r2, r3, #0x123
    subw r2, r3, #0x123
    subw r2, pc, #0x123
    addw r2, pc, #0x123
    bic.w r2, r3, #7
    and.w r2, r3, #0xfffffff0
    bfc r2, #0, #5
    bfc r2, #4, #5
    bfi r2, r3, #0, #5
    ubfx r2, r3, #1, #5
    ssat r2, #5, r3
    add.w r2, r3, r4, lsl #3
    sub.w r2, r3, r4, lsl #3
    sub.w sp, sp, r4
    rsb.w r2, r3, r4
    mov.w r2, r3, ror #5
    lsl.w r2, r3, #5
    lsl.w r2, r3, r4
    cmp.w r2, r3
    tst.w r2, #0x100
    pkhbt r2, r3, r4
    rrx r2, r3
    umull r2, r3, r4, r5
    smlal r2, r3, r4, r5
    smlaltt r2, r3, r4, r5
    smlald r2, r3, r4, r5
    umaal r2, r3, r4, r5
    udiv r2, r3, r4
    mla r2, r3, r4, r5
    smmul r2, r3, r4
    uadd8 r2, r3, r4
    uxtah r2, r3, r4
    clz r2, r3
    rbit r2, r3
    .inst.w 0xfac3f284 @ crc32b r2, r3, r4
    vpush {d8-d9}
    vpop {d8-d9}
    vpush {s16-s18}
    vldmia r2!, {d0-d3}
    vldmdb r2!, {d0-d3}
    vstmia r2, {s0-s3}
    vldr d0, [pc, #16]
    vldr s0, [pc, #-16]
    vldr d0, [r2, #16]
    vstr s0, [sp, #16]
    vldr.16 s0, [r2, #16]
    .inst.w 0xed822f84 @ vstr FPSCR, [r2, #16]
    .inst.w 0xecbd2f81 @ vldr FPSCR, [sp], #4
    vstr fpcxtns, [sp, #-4]!
    .inst.w 0xed6d8f81 @ vstr VPR, [sp, #-4]!
    vlldm r2
    vlstm r3
    vscclrm {s0-s3, vpr}
    vmov r2, s0
    vmov s0, r2
    vmov r2, r3, d0
    vmov d0, r2, r3
    vmov r2, r3, s0, s1
    vmov.32 r2, d0[1]
    vmov.u8 r2, q0[3]
    vmov.32 q0[1], r2
    vmov r2, r3, q0[2], q0[0]
    vmov q0[2], q0[0], r2, r3
    vmov.f16 r2, s0
    vmrs r2, fpscr
    vmrs apsr_nzcv, fpscr
    vmsr fpscr, r2
    vmrs r2, p0
    vdup.32 q0, r2
    mrc p15, 0, r2, c1, c0, 0
    mrc2 p15, 0, r2, c1, c0, 0
    mcr p15, 0, r2, c1, c0, 0
    mrrc p15, 0, r2, r3, c1
    mcrr p15, 0, r2, r3, c1
    cdp p1, 0, c2, c3, c1, 0
    ldc p1, c2, [r3, #16]
    stc p1, c2, [r3], #16
    vaddv.s32 r2, q0
    vaddva.u8 r2, q0
    vaddlv.s32 r2, r3, q0
    vaddlva.u32 r2, r3, q0
    vmladav.s16 r2, q0, q1
    vmladava.s8 r2, q0, q1
    vmlsdav.s16 r2, q0, q1
    vmlaldav.s16 r2, r3, q0, q1
    vmlsldav.s32 r2, r3, q0, q1
    vrmlaldavh.s32 r2, r3, q0, q1
    vabav.s8 r2, q0, q1
    vmaxv.s8 r2, q0
    vminav.s32 r2, q0
    vmaxnmv.f32 r2, q0
    vminnmav.f16 r2, q0
    vidup.u8 q0, r2, #1
    vddup.u32 q0, r2, #8
    viwdup.u16 q0, r2, r3, #4
    vdwdup.u8 q0, r2, r5, #2
    vshlc q0, r2, #5
    vctp.8 r2
    .inst.w 0xfe710f4d @ vpst
    .inst.w 0xfe310f4d @ vpnot
    vpsel q0, q1, q2
    .inst.w 0xfe010f42 @ vpt.i8 eq, q0, r2
    vcmp.f32 eq, q0, r2
    vadd.i32 q0, q1, r2
    vmla.s32 q0, q1, r2
    vqrdmlah.s16 q0, q1, r2
    vfma.f32 q0, q1, r2
    vfmas.f32 q0, q1, r2
    vshl.s8 q0, r2
    vbrsr.8 q0, q1, r2
    vadc.i32 q0, q1, q2
    vmullb.s8 q0, q1, q2
    vldrb.u8 q0, [r2], #16
    vldrw.u32 q0, [r2, #16]!
    vldrh.u32 q0, [r2, #-16]
    vldrb.s16 q0, [r2, #3]
    vstrb.32 q0, [r2], #3
    vstrw.32 q0, [r3, #-16]!
    vstrw.32 q0, [sp, #16]
    vldrw.u32 q0, [r2, q1, uxtw #2]
    vldrd.u64 q0, [q1, #16]!
    vld20.8 {q0, q1}, [r2]!
    vld21.8 {q0, q1}, [r2]
    vld43.32 {q0, q1, q2, q3}, [r2]!
    vst40.16 {q0, q1, q2, q3}, [r2]
    vst21.16 {q0, q1}, [r2]!
    vselge.f32 s0, s1, s2
""".splitlines()


def split(operands):
    """The operands, which can have commas in brackets."""
    return [field.strip() for field in re.split(r",(?![^\[{]*[\]}])", operands)]


def core(text):
    return NAMES.get(text.rstrip("!"))


def ignored(mnemonic, rest, data):
    if mnemonic.startswith((".", "@")) or not re.fullmatch(r"[a-z][\w.]*", mnemonic):
        return True
    if re.search(r"UNDEFINED|UNPREDICTABLE|<illegal|<undefined|<overflow|<invalid|<und", rest):
        return True
    # The M profile does not have these instructions and coprocessors.
    if mnemonic.startswith(("srs", "rfe")):
        return True
    if re.match(r"(ldc|stc|mcr|mrc|mcrr|mrrc|cdp)", mnemonic) and int(rest.split(",")[0]) >= 8:
        return True
    # Unpredictable, although objdump does not say it: a list that has too many
    # registers or none, a new value for the program counter, a store relative
    # to it, and arithmetic that writes to it.
    if re.match(r"(v(push|pop|ldm|stm)|f(ld|st)m)", mnemonic):
        words = int(data[4:6], 16)
        doubles = int(data[6:8], 16) & 1
        if not 0 < words <= (33 if doubles else 32):
            return True
    if data[2:4] == "f9" and not int(data[0:2], 16) & 0x10:
        # Vector instructions of the A profile.
        return True
    if mnemonic.endswith(".w") and rest.endswith(", pc"):
        return True
    if mnemonic == "ldrd" and "[pc" in rest and len(set(rest.split(", ")[:2])) == 1:
        return True
    if re.search(r"pc!|\[pc[^\]]*\]!|\[pc\], #", rest):
        return True
    if re.search(r"^(str|stm|stl|strd|stc|vst|fst)", mnemonic) and "[pc" in rest:
        return True
    if re.match(r"v(ld|st)(r[bhwd]|[24])|(st|ld)rex|(st|ld)l?a?ex", mnemonic) and "[pc" in rest:
        return True
    if rest.count("[") != rest.count("]") or re.match(r"vl(ldm|stm) *pc", f"{mnemonic} {rest}"):
        return True
    if rest.startswith("pc,"):
        allowed = rf"(mov|add|ldr|bx)({CONDITIONS})?|ldr({CONDITIONS})?\.w|bl?xn?s?|cm[pn].*|t(st|eq).*|subs"
        return not re.fullmatch(allowed, mnemonic)
    return False


def stem(mnemonic):
    if mnemonic.startswith("v"):
        return mnemonic.split(".")[0]
    return re.sub(r"\.[wn]$", "", mnemonic)


def expect(address, mnemonic, operands, conditional):
    name = stem(mnemonic)
    if conditional and re.search(f"({CONDITIONS})$", name) and not name.startswith("v"):
        name = name[:-2]
    fields = split(operands.split("@")[0]) if operands else []
    expected = describe(address, name, mnemonic, fields)
    expected.writes -= {PC, None}
    expected.values = {
        register: value
        for register, value in expected.values.items()
        if register not in expected.writes and (register != PC or value[0] == "literal")
    }
    return expected


def jump(register):
    if register == LR:
        return ("return",)
    if register == PC:
        return ("jump-unknown",)
    return ("jump-register", register, 0, -1)


def base(address):
    """The program counter in the address of a literal."""
    return address + 4 & ~3


def register_list(text):
    return {NAMES[part.strip()] for part in text.strip("{}^").split(",") if part.strip() in NAMES}


def bytes_of_list(text):
    """The size of a list of floating point registers."""
    total = 0
    for part in text.strip("{}").split(","):
        first, _, last = part.strip().partition("-")
        count = int((last or first)[1:]) - int(first[1:]) + 1
        total += count * (8 if first[0] == "d" else 4)
    return total


def written_back(expected, register, amount):
    if register == STACK_POINTER:
        expected.values[register] = ("add", register, amount)
    else:
        expected.writes.add(register)


def transfer(address, fields, write, loaded, word=False):
    """A load or a store. The last fields hold the address."""
    index = next(index for index, field in enumerate(fields) if field.startswith("["))
    text = fields[index]
    after = fields[index + 1] if len(fields) > index + 1 else None
    inside = split(text.rstrip("!").strip("[]"))
    expected = Expected(set(loaded))
    register = core(inside[0])
    if register is None:
        # The addresses are in a vector register.
        return expected
    if len(inside) > 1 and not inside[1].startswith("#"):
        if text.endswith("!"):
            raise ValueError("an index register with a new base")
        return expected
    offset = number(inside[1]) if len(inside) > 1 else 0
    if register == PC:
        target = base(address) + offset & 0xFFFFFFFF
        if word:
            expected.writes = set()
            for step, target_register in enumerate(loaded):
                expected.values[target_register] = ("literal", target + 4 * step)
        else:
            expected.memory = ("read", target)
        return expected
    if text.endswith("!"):
        written_back(expected, register, offset)
    if after and after.startswith("#"):
        written_back(expected, register, number(after))
    if register != STACK_POINTER:
        expected.memory = ("access", register, offset, int(write))
    return expected


def multiple(name, fields, load, size, loaded):
    """Loads and stores of a list of registers."""
    register = core(fields[0])
    decrement = "db" in name
    expected = Expected(set(loaded))
    if fields[0].endswith("!"):
        written_back(expected, register, -size if decrement else size)
    if register != STACK_POINTER:
        offset = -size if decrement else 0
        expected.memory = ("access", register, offset, int(not load))
    if PC in loaded:
        returns = register == STACK_POINTER
        expected.flow = ("return",) if returns else ("jump-unknown",)
    return expected


def describe(address, name, mnemonic, fields):
    registers = [core(field) for field in fields]
    first = registers[0] if registers else None

    def target():
        return int(fields[-1].split()[0], 16) & 0xFFFFFFFF

    if re.fullmatch("it[te]*", name):
        return Expected(condition=len(name) - 1)
    if name == "b":
        return Expected(flow=("jump", target(), -1))
    if re.fullmatch(f"b({CONDITIONS})|cbn?z", name):
        return Expected(flow=("branch", target()))
    if name in ("bl", "blx", "blxns"):
        if first is not None:
            return Expected(set(CALL), flow=("call-register", first, 0))
        return Expected(set(CALL), flow=("call", target()))
    if name in ("bx", "bxns", "bxj"):
        return Expected(flow=jump(first))
    if name == "bxaut":
        return Expected(flow=jump(registers[1]))
    if name in ("tbb", "tbh"):
        return Expected(flow=("jump-unknown",))
    if name in ("le", "letp", "wls", "wlstp") or name.startswith("wlstp."):
        writes = {LR} if first == LR else set()
        return Expected(writes, flow=("branch", target()))
    if name.startswith("dls"):
        return Expected({LR})
    if name == "udf":
        return Expected(flow=("stop",))
    if name == "svc":
        return Expected(set(CALL))
    if name == "eret" or name == "subs" and first == PC:
        return Expected(flow=("return",))
    if name == "msr":
        # The register can be the stack pointer that the code uses now.
        return Expected({13} if fields[0].upper() in ("MSP", "PSP", "CONTROL") else set())
    if name == "bkpt":
        return Expected(flow=("break",))
    if name in NOTHING:
        return Expected()
    if name.startswith(("v", "fld", "fst")):
        return floating(address, name, mnemonic, fields, registers)
    if name in ("push", "pop"):
        listed = register_list(fields[0])
        load = name == "pop"
        direction = "ia" if load else "db"
        return multiple(direction, ["sp!"], load, 4 * len(listed), listed if load else [])
    if name.startswith(("ldm", "stm")):
        listed = register_list(fields[1])
        load = name[0] == "l"
        return multiple(name, fields, load, 4 * len(listed), listed if load else [])
    if name == "clrm":
        return Expected(register_list(fields[0]))
    if name.startswith(("ldc", "stc")):
        return transfer(address, fields, name[0] == "s", [])
    if name.startswith(("mrc", "mrrc")):
        # The other operands are numbers and coprocessor registers.
        return Expected(set(registers))
    if re.match(r"(ldr|lda|str|stl)", name):
        load = name[0] == "l"
        if load:
            loaded = registers[: 2 if name == "ldrd" or name.endswith("exd") else 1]
        else:
            # The result of an exclusive store
            loaded = registers[:1] if "ex" in name else []
        # The literal form of `ldr` has this name for some offsets.
        word = name in ("ldr", "ldrd", "ldrt")
        expected = transfer(address, fields, not load, loaded, word)
        if name == "ldr" and first == PC:
            inside = split(fields[1].rstrip("!").strip("[]"))
            constant = len(inside) == 1 or inside[1].startswith("#")
            origin = core(inside[0]) if constant else None
            expected.flow = {13: ("return",), 15: ("jump-register", 15, 0, -1)}.get(
                origin, ("jump-unknown",)
            )
        return expected
    if name in PAIRS:
        return Expected(set(registers[:2]))
    return arithmetic(address, name, mnemonic, fields, registers)


def arithmetic(address, name, mnemonic, fields, registers):
    first = registers[0]
    written = Expected({first})
    if first == PC:
        # `mov` and `add` with sixteen bits.
        return Expected(flow=jump(registers[1]) if name == "mov" else ("jump-unknown",))
    last = fields[-1]
    # With two operands, the destination is also the first source.
    source = registers[1] if len(fields) > 2 else first
    if match := re.fullmatch(r"(mov|mvn|add|sub|lsl|and|bic)s?", name):
        name = match[1]
    if name in ("movw", "mov", "mvn") and last.startswith("#") and len(fields) == 2:
        value = number(last) & 0xFFFFFFFF
        return Expected(values={first: ("set", value ^ 0xFFFFFFFF if name == "mvn" else value)})
    if name == "movt":
        return Expected(values={first: ("high", number(last))})
    if name == "mov" and len(fields) == 2:
        if registers[1] == PC:
            return Expected(values={first: ("set", address + 4)})
        return Expected(values={first: ("add", registers[1], 0)})
    if name == "mov" and last.startswith("lsl #"):
        return Expected(values={first: ("shift", source, number(last[4:]))})
    if name in ("add", "sub", "addw", "subw"):
        sign = 1 if name.startswith("add") else -1
        if last.startswith("#"):
            value = sign * number(last)
            if source == PC:
                if mnemonic not in ("add", "addw", "subw"):
                    return written
                return Expected(values={first: ("set", base(address) + value & 0xFFFFFFFF)})
            value = (value + (1 << 31)) % (1 << 32) - (1 << 31)
            return Expected(values={first: ("add", source, value)})
        shift = 0
        right = registers[-1]
        if right is None:
            if not last.startswith("lsl #"):
                return written
            shift, right, fields = number(last[4:]), registers[-2], fields[:-1]
        source = registers[1] if len(fields) > 2 else first
        if right == PC and len(fields) == 2:
            return Expected(values={first: ("add", first, address + 4)})
        if PC in (source, right):
            return written
        return Expected(values={first: ("sum", source, right, shift, int(sign < 0))})
    if name == "lsl" and last.startswith("#"):
        return Expected(values={first: ("shift", source, number(last))})
    if name in ("and", "bic") and last.startswith("#"):
        value = number(last) & 0xFFFFFFFF
        value = value ^ 0xFFFFFFFF if name == "bic" else value
        value = -value & 0xFFFFFFFF
        if value and value & (value - 1) == 0:
            return Expected(values={first: ("align", source, value)})
        return written
    if name == "bfc" and number(fields[1]) == 0:
        width = number(fields[2])
        if width == 32:
            return Expected(values={first: ("set", 0)})
        return Expected(values={first: ("align", first, 1 << width)})
    # The first operand is the destination.
    return written


def floating(address, name, mnemonic, fields, registers):
    """Floating point and vector instructions."""
    if name.startswith(("vpush", "vpop")):
        load = name.startswith("vpop")
        return multiple("ia" if load else "db", ["sp!"], load, bytes_of_list(fields[0]), [])
    if re.match(r"(v|f)(ld|st)m", name):
        size = bytes_of_list(fields[1]) + (4 if name[0] == "f" else 0)
        return multiple(name, fields, name[1] == "l", size, [])
    if name.startswith(("vlldm", "vlstm")):
        register = next(entry for entry in registers if entry is not None)
        return Expected(memory=("access", register, 0, int(name.startswith("vls"))))
    if name.startswith(("vldr", "vstr")):
        return transfer(address, fields, name[1] == "s", [])
    if re.match(r"v(ld|st)[24]\d", name):
        expected = transfer(address, fields, name[1] == "s", [])
        if fields[-1].endswith("!"):
            expected.writes.add(core(fields[-1].strip("[]!")))
        return expected
    if name.startswith(("vctp", "vmsr")):
        return Expected()
    if name.startswith(("vidup", "vddup", "viwdup", "vdwdup", "vshlc")):
        return Expected({registers[1]})
    # Core registers before the first other operand are destinations.
    writes = set()
    for register in registers:
        if register is None:
            break
        writes.add(register)
    return Expected(writes)
