/* The addresses are those of an ESP32. The flash is at two places: code and
   constants. The code in RAM is near enough to call the flash directly. */
ENTRY(_start)
MEMORY
{
  IRAM (rwx) : ORIGIN = 0x40080000, LENGTH = 128K
  FLASH_TEXT (rx) : ORIGIN = 0x400D0020, LENGTH = 64K
  FLASH_RODATA (r) : ORIGIN = 0x3F400020, LENGTH = 64K
  DRAM (rw) : ORIGIN = 0x3FFB0000, LENGTH = 32K
}
SECTIONS
{
  /* A literal pool must be before the code that reads it. */
  .iram0.text : ALIGN(4) { *(.ramtext.literal .literal.ramtext .ramtext .ramtext.*) } > IRAM
  .flash.text : ALIGN(4) { *(.literal .literal.* .text.literal .text.*.literal) *(.text .text.*) } > FLASH_TEXT
  .flash.rodata : ALIGN(4) { *(.rodata .rodata.*) } > FLASH_RODATA
  .dram0.data : ALIGN(4) { *(.data .data.*) } > DRAM
  .dram0.bss (NOLOAD) : { *(.bss .bss.*) } > DRAM
  /* GNU ld removes this section if nothing refers to it. */
  .stack_sizes 0 : { KEEP(*(.stack_sizes)) }
  /DISCARD/ : { *(.eh_frame) *(.xtensa.info) *(.xt.prop .xt.prop.*) *(.xt.lit .xt.lit.*) }
}
