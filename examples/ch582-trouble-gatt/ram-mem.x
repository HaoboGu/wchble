/* Compiler-generated PDU copies are on the same deadline as the radio code.
 * Extend qingke-rt's contiguous startup copy, rather than override memcpy. */
SECTIONS
{
    .highcode_mem : ALIGN(4)
    {
        *(.text.memcpy .text.memset)
        *(.text.*compiler_builtins*3mem6memcpy)
        *(.text.*compiler_builtins*3mem6memset)
        . = ALIGN(4);
        _highcode_vma_end = .;
    } >RAM AT>FLASH
}
INSERT AFTER .highcode;

/* Keep the SRAM gap above the measured LESC pairing peak. The verified
 * firmware used 15,380 bytes of its 17,192-byte gap, leaving 1,812 bytes.
 * Require at least 1 KiB beyond that peak. build.rs passes this script before
 * link.x, so LLD can resolve both symbols. */
ASSERT(_stack_start - _ebss >= 16408, "CH582 trouble-gatt pairing stack margin below 1 KiB");
