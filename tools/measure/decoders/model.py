"""The effect of one instruction, as the text of objdump describes it."""

import dataclasses


@dataclasses.dataclass
class Expected:
    """What a decoder must return.

    `writes` has all the written registers. `values` has the registers whose
    new value the text gives: `("add", source, number)`, `("set", number)`,
    `("high", number)`, `("literal", address)`, `("sum", left, right, shift,
    subtract)`, `("shift", source, amount)` or `("align", source, alignment)`.
    `memory` is `("access", base, offset, write)` or `("read", address)`.
    """

    writes: set = dataclasses.field(default_factory=set)
    values: dict = dataclasses.field(default_factory=dict)
    flow: tuple = ("next",)
    memory: tuple | None = None
    condition: int = 0


def number(text):
    """A number in the notations of objdump."""
    return int(text.strip().lstrip("#"), 0)


def signed(value):
    """The signed form of a number of 32 bits."""
    value &= 0xFFFFFFFF
    return value - (1 << 32) if value >> 31 else value
