    .section .text.assembly, "ax", @progbits

    # 32 + 48 = 80 bytes.
    .global adjusted_twice
    .type adjusted_twice, @function
adjusted_twice:
    addi sp, sp, -32
    beqz a0, 1f
    addi sp, sp, -48
    sw a0, 0(sp)
    addi sp, sp, 48
1:
    addi sp, sp, 32
    ret
    .size adjusted_twice, . - adjusted_twice

    # 32 bytes. The next symbol gives the end.
    .global without_size
    .type without_size, @function
without_size:
    addi sp, sp, -32
    addi sp, sp, 32
    ret

    # 48 bytes. The symbol has no type.
    .global label_only
label_only:
    addi sp, sp, -48
    addi sp, sp, 48
    ret

    # 16 + 64 = 80 bytes, in the second case only.
    .global table_jump
    .type table_jump, @function
table_jump:
    addi sp, sp, -16
    slli a0, a0, 2
    lla a1, .Ltable
    add a1, a1, a0
    lw a1, 0(a1)
    jr a1
.Lfirst:
    addi sp, sp, 16
    ret
.Lsecond:
    addi sp, sp, -64
    addi sp, sp, 80
    ret
    .size table_jump, . - table_jump

    # No measure: the caller gives the number of turns.
    .global grows_in_loop
    .type grows_in_loop, @function
grows_in_loop:
    mv t0, sp
1:
    addi sp, sp, -16
    addi a0, a0, -1
    bnez a0, 1b
    mv sp, t0
    ret
    .size grows_in_loop, . - grows_in_loop

    # No measure: the new stack is not known.
    .global switches_stack
    .type switches_stack, @function
switches_stack:
    lw sp, 0(a0)
    ret
    .size switches_stack, . - switches_stack

    # 16 + 32 = 48 bytes. The compilers make such calls with `-msave-restore`.
    .global saves_through_t0
    .type saves_through_t0, @function
saves_through_t0:
    jal t0, save_registers
    addi sp, sp, -32
    addi sp, sp, 32
    j restore_registers
    .size saves_through_t0, . - saves_through_t0

    .global save_registers
    .type save_registers, @function
save_registers:
    addi sp, sp, -16
    sw ra, 12(sp)
    jr t0
    .size save_registers, . - save_registers

    .global restore_registers
    .type restore_registers, @function
restore_registers:
    lw ra, 12(sp)
    addi sp, sp, 16
    ret
    .size restore_registers, . - restore_registers

    # 304 bytes. Only the section `.stack_sizes` has this number.
    .global only_in_section
    .type only_in_section, @function
only_in_section:
    lw sp, 0(a0)
    ret
    .size only_in_section, . - only_in_section

    .section .stack_sizes, "", @progbits
    .word only_in_section
    .uleb128 304

    .section .rodata.assembly, "a", @progbits
    .p2align 2
.Ltable:
    .word .Lfirst
    .word .Lsecond
