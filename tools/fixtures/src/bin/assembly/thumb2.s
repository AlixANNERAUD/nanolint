    .section .text.assembly2, "ax", %progbits
    .syntax unified
    .thumb

    @ 8 + 128 = 136 bytes, in the second case only.
    .global table_branch
    .type table_branch, %function
    .p2align 2
table_branch:
    push {{r4, lr}}
    tbb [pc, r0]
.Lbytes:
    .byte (.Lone - .Lbytes) / 2
    .byte (.Ltwo - .Lbytes) / 2
    .p2align 1
.Lone:
    pop {{r4, pc}}
.Ltwo:
    sub sp, #128
    add sp, #128
    pop {{r4, pc}}
    .size table_branch, . - table_branch
