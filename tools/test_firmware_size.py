import unittest

from firmware_size import layout, main_reservation, violations

# PT_LOAD spans a hole between BSS and the DMA reservation at the top of RAM.
# The LMA of .data also includes padding after .text.
ELF = """
  [ 1] .init PROGBITS 00000000 1000 000004 00 AX 0 0 4
  [ 2] .highcode PROGBITS 20003800 1800 000100 00 AX 0 0 4
  [ 3] .data PROGBITS 20003900 2900 000004 00 WA 0 0 4
  [ 4] .bss NOBITS 20003904 2904 0000fc 00 WA 0 0 4
  [ 5] .dma_buffer NOBITS 20007cd0 2904 000324 00 WA 0 0 4
  LOAD 0x1000 0x00000000 0x00000000 0x004 0x004 R E 0x1000
  LOAD 0x1800 0x20003800 0x00000004 0x100 0x100 R E 0x1000
  LOAD 0x2900 0x20003900 0x00001000 0x004 0x004 RW 0x1000
  LOAD 0x2904 0x20003904 0x20003904 0x000 0x46f0 RW 0x1000
  2: 20003800 0 NOTYPE GLOBAL DEFAULT 2 _highcode_vma_start
  3: 20003900 0 NOTYPE GLOBAL DEFAULT 2 _highcode_vma_end
  4: 20003a00 0 NOTYPE GLOBAL DEFAULT 4 _ebss
  5: 20007cd0 0 NOTYPE GLOBAL DEFAULT ABS _stack_start
  6: 20003880 128 FUNC LOCAL DEFAULT 2 example::respond
"""


class FirmwareSize(unittest.TestCase):
    def test_counts_load_padding_and_reserved_ram_once(self):
        self.assertEqual(layout(ELF, "ch573", ["example::respond"]), {
            "flash": 4100, "highcode": 256, "static_ram": 512 + 816,
            "stack_gap": 0x7cd0 - 0x3a00, "reserved_above_stack": 816,
        })

    def test_rejects_missing_symbols_wrong_chip_and_stack_collision(self):
        for text, chip in [(ELF.replace("_ebss", "missing"), "ch573"), (ELF, "ch585"),
                           (ELF.replace("NOBITS 20007cd0", "NOBITS 20007cc0"), "ch573"),
                           (ELF.replace("LOAD ", "OTHER "), "ch573")]:
            with self.subTest(chip=chip), self.assertRaises(ValueError):
                layout(text, chip)

    def test_all_instances_must_fit_in_highcode(self):
        for text in [ELF.replace("example::respond", "other"),
                     ELF.replace("128 FUNC", "129 FUNC"),
                     ELF + "7: 00001000 4 FUNC LOCAL DEFAULT 1 example::respond"]:
            with self.assertRaises(ValueError):
                layout(text, "ch573", ["example::respond"])

    def test_fixed_main_adjustment_is_not_a_stack_high_water_mark(self):
        head = "<main>:\n0: addi sp, sp, -256\n2: sw ra, 252(sp)\n"
        tail = "12: sub sp, sp, a0\n16: andi sp, sp, -32"
        self.assertEqual(main_reservation(head + "4: lui a0, 9\n8: addi a0, a0, -1088\n" + tail), 36032)
        self.assertEqual(main_reservation(head + "4: li a0, 11\n8: slli a0, a0, 11\n" + tail), 22784)
        with self.assertRaises(ValueError):
            main_reservation(head + "4: call other\n" + tail)

    def test_limits_inclusive(self):
        row = layout(ELF, "ch573")
        limits = dict(flash=4100, static_ram=1328, highcode=256, stack_gap=row["stack_gap"])
        self.assertEqual(list(violations(row, limits)), [])
        for key in limits:
            limits[key] += 1 if key == "stack_gap" else -1
        self.assertEqual(len(list(violations(row, limits))), 4)


if __name__ == "__main__":
    unittest.main()
