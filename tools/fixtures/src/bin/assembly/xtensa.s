    .section .text.assembly, "ax", @progbits

    # 32 + 64 = 96 bytes.
    .global adjusted_twice
    .type adjusted_twice, @function
    .p2align 2
adjusted_twice:
    entry a1, 32
    beqz a2, .Lsmall
    addi a8, a1, -64
    movsp a1, a8
.Lsmall:
    retw
    .size adjusted_twice, . - adjusted_twice

    # 48 bytes. The next symbol gives the end.
    .global without_size
    .type without_size, @function
    .p2align 2
without_size:
    entry a1, 48
    retw

    # 64 bytes. The symbol has no type.
    .global label_only
    .p2align 2
label_only:
    entry a1, 64
    retw

    .p2align 2
.Lpool:
    .word .Ltable

    # 32 + 80 = 112 bytes, in the second case only.
    .global table_jump
    .type table_jump, @function
    .p2align 2
table_jump:
    entry a1, 32
    l32r a8, .Lpool
    addx4 a8, a2, a8
    l32i a8, a8, 0
    jx a8
.Lfirst:
    retw
.Lsecond:
    addi a8, a1, -80
    movsp a1, a8
    retw
    .size table_jump, . - table_jump

    # No measure: the caller gives the number of turns.
    .global grows_in_loop
    .type grows_in_loop, @function
    .p2align 2
grows_in_loop:
    entry a1, 32
.Lagain:
    addi a8, a1, -16
    movsp a1, a8
    addi a2, a2, -1
    bnez a2, .Lagain
    retw
    .size grows_in_loop, . - grows_in_loop

    # No measure: the new stack is not known.
    .global switches_stack
    .type switches_stack, @function
    .p2align 2
switches_stack:
    entry a1, 32
    l32i a8, a2, 0
    movsp a1, a8
    retw
    .size switches_stack, . - switches_stack

    # 304 bytes. Only the section `.stack_sizes` has this number.
    .global only_in_section
    .type only_in_section, @function
    .p2align 2
only_in_section:
    entry a1, 32
    l32i a8, a2, 0
    movsp a1, a8
    retw
    .size only_in_section, . - only_in_section

    .section .stack_sizes, "", @progbits
    .word only_in_section
    .uleb128 304

    .section .rodata.assembly, "a", @progbits
    .p2align 2
.Ltable:
    .word .Lfirst
    .word .Lsecond
