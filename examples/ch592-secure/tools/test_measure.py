"""Synthetic parked-state fixtures. No device data or keys are needed."""

import struct
import unittest
from unittest.mock import Mock, patch

import measure


class Measurement(unittest.TestCase):
    def setUp(self):
        self.w = [0] * measure.WORDS
        for index in (2, 3, 4, 7, 8, 10, 12, 13, 14, 15, 16, 29, 33, 47):
            self.w[index] = 1
        self.w[1] = 2
        self.w[0], self.w[5], self.w[9] = 3, 0x13, 2
        self.w[39], self.w[44], self.w[45], self.w[46] = 30_000_000, 6, 2, 247
        self.w[49], self.w[53], self.w[54], self.w[55] = 2, 2, 10, 10

    def test_stack_paint_from_bss_until_first_changed_word(self):
        layout = {"STATS": (32, 4 * len(self.w)), "_ebss": (14000, 0),
                  "_stack_start": (measure.RAM, 0)}
        ram = bytearray(measure.RAM)
        struct.pack_into(f"<{len(self.w)}I", ram, 32, *self.w)
        ram[14000:16000] = measure.PAINT * 500
        words, sizes = measure.snapshot(ram, layout)
        self.assertEqual(words, tuple(self.w))
        self.assertEqual(sizes["untouched"], 2000)
        self.assertEqual(sizes["painted_peak"], measure.RAM - 16000)
        for bad in (ram[:-4], bytes(measure.RAM), ram[:14000] + bytes(measure.RAM - 14000)):
            with self.assertRaises(ValueError):
                measure.snapshot(bad, layout)

    def test_credit_pool_security_and_timing_are_independent(self):
        self.assertEqual(measure.audit(self.w, 1, 1, 30, 2, False), [])
        for key in (1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
                    20, 21, 22, 24, 26, 29, 30, 33, 39, 42, 43, 44, 45, 46, 47,
                    48, 49, 50, 51, 52, 53, 54, 55):
            with self.subTest(word=key):
                bad = self.w.copy()
                bad[key] = 0 if bad[key] else 1
                self.assertTrue(measure.audit(bad, 1, 1, 30, 2, False))

    def test_first_enrollment_and_expected_hci_status(self):
        self.w[1] = 1
        self.w[2], self.w[6], self.w[8], self.w[26] = 0, 1, 0, 0x202802
        self.assertEqual(measure.audit(self.w, 1, 1, 30, 2, True), [])
        self.assertTrue(measure.audit(self.w, 1, 1, 30, 2, False))

    def test_saturation_and_retries_are_not_allocation_failures(self):
        self.w[23], self.w[56], self.w[57] = 4, 2, 3
        self.assertEqual(measure.audit(self.w, 1, 1, 30, 2, False), [])
        self.w[49] = 3
        self.assertTrue(measure.audit(self.w, 1, 1, 30, 2, False))

    def test_invalid_budgets_and_wrong_observation_count(self):
        for args in ((0, 1, 30, 2), (2, 1, 30, 4), (1, 1, 1800, 4), (1, 1, 30, 3)):
            with self.assertRaises(ValueError):
                measure.audit(self.w, *args, False)
        self.assertTrue(measure.audit(self.w, 1, 2, 30, 2, False))

    def test_rejects_incomplete_or_unrelated_ram_code(self):
        elf = Mock()
        elf.read_bytes.return_value = b"headabcdefgh"
        sections = ("[ 1] .highcode PROGBITS 20000000 04 04 AX\n"
                    "[ 2] .highcode_mem PROGBITS 20000004 08 04 AX\n")
        with patch.object(measure.subprocess, "check_output", return_value=sections) as run:
            self.assertEqual(measure.check_code(elf, b"abcdefgh"), 8)
            for ram in (b"abcd", b"abcdxyzw", b"0000efgh"):
                with self.assertRaises(ValueError):
                    measure.check_code(elf, ram)
            run.return_value = sections.splitlines()[0]
            with self.assertRaises(ValueError):
                measure.check_code(elf, b"abcdefgh")
