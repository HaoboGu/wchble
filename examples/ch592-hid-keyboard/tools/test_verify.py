"""Regression tests for asynchronous btgatt-client output."""

import unittest

from verify import BOOT, REPORT, Client


def notice(handle=REPORT, length=8):
    return f"Handle Value Not/Ind: {handle} - ({length} bytes): " + "00 " * length + "\n"


class Notifications(unittest.TestCase):
    def setUp(self):
        self.client = Client(None, False)
        self.client.allowed = REPORT

    def test_split_notification_before_registration_reply(self):
        line = notice()
        self.client.receive(line[:28])
        self.client.receive(line[28:] + "Registered notify handler!\n")
        self.client.expect("Registered notify handler!")
        self.assertEqual([n[1:] for n in self.client.notices], [(REPORT, 8)])

    def test_unexpected_input_during_request(self):
        with self.assertRaisesRegex(RuntimeError, "unexpected notification"):
            self.client.receive(notice(BOOT) + "Write successful\n")

    def test_suspend_includes_command_and_mode_read(self):
        self.client.allowed = None
        with self.assertRaisesRegex(RuntimeError, "unexpected notification"):
            self.client.receive("Write command sent\n" + notice() + "Read value (1 bytes): 00 \n")

    def test_invalid_length_or_data(self):
        for line in (notice(length=0), notice(length=7), notice(length=9),
                     notice().replace("00 ", "04 ", 1)):
            with self.subTest(line=line), self.assertRaisesRegex(RuntimeError, "wrong input"):
                self.client.receive(line)


if __name__ == "__main__":
    unittest.main()
