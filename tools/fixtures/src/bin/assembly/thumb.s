    .section .text.assembly, "ax", %progbits
    .syntax unified
    .thumb

    @ 8 + 24 + 40 = 72 bytes.
    .global adjusted_twice
    .type adjusted_twice, %function
    .p2align 2
adjusted_twice:
    push {{r4, lr}}
    sub sp, #24
    cmp r0, #0
    beq 1f
    sub sp, #40
    movs r4, r0
    add sp, #40
1:
    add sp, #24
    pop {{r4, pc}}
    .size adjusted_twice, . - adjusted_twice

    @ 8 + 24 = 32 bytes. The next symbol gives the end.
    .global without_size
    .type without_size, %function
    .p2align 2
without_size:
    push {{r4, lr}}
    sub sp, #24
    add sp, #24
    pop {{r4, pc}}

    @ 40 bytes. The symbol has no type.
    .global label_only
    .p2align 2
label_only:
    sub sp, #40
    add sp, #40
    bx lr

    @ 8 + 64 = 72 bytes, in the second case only. The table is in the code.
    .global table_jump
    .type table_jump, %function
    .p2align 2
table_jump:
    push {{r4, lr}}
    lsls r0, r0, #2
    adr r1, .Ltable
    ldr r1, [r1, r0]
    mov pc, r1
    .p2align 2
.Ltable:
    .word .Lfirst
    .word .Lsecond
.Lfirst:
    sub sp, #16
    add sp, #16
    pop {{r4, pc}}
.Lsecond:
    sub sp, #64
    add sp, #64
    pop {{r4, pc}}
    .size table_jump, . - table_jump

    @ No measure: the caller gives the number of turns.
    .global grows_in_loop
    .type grows_in_loop, %function
    .p2align 2
grows_in_loop:
    mov r3, sp
1:
    sub sp, #16
    subs r0, r0, #1
    bne 1b
    mov sp, r3
    bx lr
    .size grows_in_loop, . - grows_in_loop

    @ No measure: the new stack is not known.
    .global switches_stack
    .type switches_stack, %function
    .p2align 2
switches_stack:
    push {{r4, lr}}
    ldr r1, [r0]
    mov sp, r1
    pop {{r4, pc}}
    .size switches_stack, . - switches_stack

    @ 304 bytes. Only the section `.stack_sizes` has this number.
    .global only_in_section
    .type only_in_section, %function
    .p2align 2
only_in_section:
    push {{r4, lr}}
    ldr r1, [r0]
    mov sp, r1
    pop {{r4, pc}}
    .size only_in_section, . - only_in_section

    .section .stack_sizes, "", %progbits
    .word only_in_section
    .uleb128 304
