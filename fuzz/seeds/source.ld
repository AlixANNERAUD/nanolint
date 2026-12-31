MEMORY
{
  FLASH (rx) : ORIGIN = 0x08000000, LENGTH = 64K
  RAM (rwx) : ORIGIN = 0x20000000, LENGTH = 32K
}
SECTIONS
{
  .text : { *(.text .text.*) } > FLASH
  .rodata : { *(.rodata .rodata.*) } > FLASH
  .ramtext : { *(.ramtext .ramtext.*) } > RAM AT > FLASH
  /DISCARD/ : { *(.ARM.exidx .ARM.exidx.*) *(.eh_frame) *(.debug_loc) *(.debug_loclists) *(.debug_aranges) *(.debug_pubnames) *(.debug_pubtypes) *(.debug_gnu_pubnames) *(.debug_gnu_pubtypes) *(.comment) }
}
