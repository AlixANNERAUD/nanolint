"""Xtensa with the windowed registers, from the text of objdump."""

import re

from model import Expected, number, signed

STACK_POINTER = 1
# Registers that a call can change, by the rotation of the window.
CALL = {
    0: {0, *range(2, 12)},
    4: set(range(4, 16)),
    8: set(range(8, 16)),
    12: set(range(12, 16)),
}
LOADS = {"l8ui", "l16ui", "l16si", "l32i", "l32i.n", "l32ai", "lsi", "l32e"}
STORES = {"s8i", "s16i", "s32i", "s32i.n", "s32ri", "s32nb", "ssi", "s32e"}
# These read all their address registers.
READ_ONLY = """
    ssr ssl ssa8l ssa8b ssai wer wfr break break.n syscall simcall ill ill.n nop nop.n
    memw extw isync rsync esync dsync excw waiti rotw iitlb idtlb witlb wdtlb
    ldct dpfr dpfw dpfro dpfwo dhwb dhwbi dhi dii ipf ihi iii dpfl dhu diu
    diwb diwbi ipfl ihu iiu sict sicw lsx ssx
    any4 any8 all4 all8 andb andbc orb orbc xorb
    ee.clr_bit_gpio_out ee.set_bit_gpio_out ee.wr_mask_gpio_out
    ee.movi.32.q ee.ldxq.32 ee.stxq.32
    ee.vprelu.s8 ee.vprelu.s16 ee.vrelu.s8 ee.vrelu.s16
    ee.srcmb.s8.qacc ee.srcmb.s16.qacc
    wf64r wrmsk_expstate setb_expstate clrb_expstate
""".split()
UPDATE = (".ip", ".xp", ".incp", ".decp", ".qup", ".uaup")


def ignored(mnemonic, rest, data):
    if mnemonic == "lsi" and (data[1], data[2]) != ("3", "0"):
        # The objdump of the ESP32 gives this name to unknown encodings.
        return True
    return not mnemonic or mnemonic.startswith(".")


def stem(mnemonic):
    return re.sub(r"^([rwx][su]r)\..*", r"\1", mnemonic)


def core(text):
    found = re.fullmatch(r"a(\d+)", text)
    return int(found[1]) if found else None


def expect(address, mnemonic, operands, conditional):
    fields = [field.strip() for field in operands.split(",")]
    registers = [core(field) for field in fields]
    first = registers[0]
    used = [register for register in registers if register is not None]

    def value(index):
        return signed(number(fields[index].split()[0]))

    def target():
        return int(fields[-1].split()[0], 16) & 0xFFFFFFFF

    if mnemonic == "l32r":
        return Expected(values={first: ("literal", target())})
    if found := re.fullmatch(r"call(\d+)", mnemonic):
        return Expected(set(CALL[int(found[1])]), flow=("call", target()))
    if found := re.fullmatch(r"callx(\d+)", mnemonic):
        return Expected(set(CALL[int(found[1])]), flow=("call-register", first, 0))
    if mnemonic == "j":
        return Expected(flow=("jump", target(), -1))
    if mnemonic == "jx":
        flow = ("jump-register", first, 0, -1) if first else ("return",)
        return Expected(flow=flow)
    if re.fullmatch(r"(ret|retw)(\.n)?|rf(e|i|de|wo|wu|do|dd|me|ue)", mnemonic):
        return Expected(flow=("return",))
    if mnemonic in ("ill", "ill.n"):
        return Expected(flow=("stop",))
    if mnemonic == "loop":
        return Expected()
    if mnemonic in ("break", "break.n"):
        return Expected(flow=("break",))
    branch = mnemonic[0] == "b"
    if branch or mnemonic in ("loopnez", "loopgtz"):
        return Expected(flow=("branch", target()))

    if mnemonic == "entry":
        return Expected(values={first: ("add", first, -value(1))})
    if mnemonic in ("addi", "addi.n", "addmi"):
        return Expected(values={first: ("add", registers[1], value(2))})
    if mnemonic in ("mov", "mov.n", "movsp"):
        return Expected(values={first: ("add", registers[1], 0)})
    if mnemonic == "or" and registers[1] == registers[2]:
        return Expected(values={first: ("add", registers[1], 0)})
    if mnemonic in ("movi", "movi.n"):
        return Expected(values={first: ("set", value(1) & 0xFFFFFFFF)})
    if mnemonic in ("add", "add.n", "sub"):
        sum = ("sum", registers[1], registers[2], 0, int(mnemonic == "sub"))
        return Expected(values={first: sum})
    if found := re.fullmatch(r"addx([248])", mnemonic):
        shift = {"2": 1, "4": 2, "8": 3}[found[1]]
        return Expected(values={first: ("sum", registers[2], registers[1], shift, 0)})
    if mnemonic == "slli" and value(2) < 32:
        return Expected(values={first: ("shift", registers[1], value(2))})

    if mnemonic in LOADS or mnemonic in STORES:
        write = mnemonic in STORES
        memory = ("access", registers[1], value(2), int(write))
        writes = set() if write or first is None else {first}
        return Expected(writes, memory=memory)
    if mnemonic == "s32c1i":
        return Expected({first}, memory=("access", registers[1], value(2), 1))
    if mnemonic in ("lsip", "ssip", "lsiu", "ssiu"):
        # The names say how the base changes: after the access, or before it.
        offset = 0 if mnemonic.endswith("p") else value(2)
        memory = ("access", registers[1], offset, int(mnemonic[0] == "s"))
        return Expected({registers[1]}, memory=memory)
    if mnemonic in ("lsxp", "ssxp", "lsxu", "ssxu"):
        return Expected({registers[1]})
    if mnemonic in ("ld.qr", "st.qr"):
        write = int(mnemonic[0] == "s")
        return Expected(memory=("access", used[0], value(2), write))
    if mnemonic in ("lddr32.p", "sddr32.p"):
        return Expected({first}, memory=("access", first, 0, int(mnemonic[0] == "s")))
    if mnemonic.endswith((".ldinc", ".lddec")) or mnemonic in ("ldinc", "lddec"):
        offset = 4 if mnemonic.endswith("ldinc") else -4
        return Expected({registers[1]}, memory=("access", registers[1], offset, 0))

    if mnemonic.startswith("ee."):
        return vector(mnemonic, used)
    if mnemonic.startswith(("wsr", "wur", "mul.", "umul.", "mula.", "muls.")):
        return Expected()
    if mnemonic in READ_ONLY or first is None:
        return Expected()
    # The first operand is the destination.
    return Expected({first})


def vector(mnemonic, used):
    """The vector instructions of the ESP32-S3."""
    if mnemonic in READ_ONLY or not used:
        return Expected()
    if mnemonic in ("ee.srs.accx", "ee.get_gpio_in", "ee.movi.32.a", "ee.bitrev"):
        return Expected({used[0]})
    if mnemonic.startswith("ee.fft.ams.s16.st."):
        # The first register collects a part of the result.
        return Expected(set(used), memory=("access", used[1], 0, 1))
    if mnemonic in ("ee.srcxxp.2q", "ee.slcxxp.2q"):
        # They update a register and do not read memory.
        return Expected({used[0]})
    if mnemonic in ("ee.vldbc.8", "ee.vldbc.16", "ee.vldbc.32"):
        return Expected(memory=("access", used[0], 0, 0))
    if mnemonic.endswith(UPDATE):
        write = re.search(r"\.(st|stf|vst|srcq)\b", mnemonic) is not None
        return Expected({used[0]}, memory=("access", used[0], 0, int(write)))
    raise ValueError("a vector instruction without a rule")
