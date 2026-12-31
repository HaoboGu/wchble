"""Verify the CH592 keyboard with BlueZ's interactive btgatt-client."""

import argparse
import os
import re
import select
import signal
import subprocess
import time

REPORT_MAP = bytes.fromhex(
    "05010906a101050719e029e71500250175019508810295017508810195057501"
    "050819012905910295017503910195067508150025650507190029658100c0"
)
NOTICE = re.compile(r"Handle Value Not/Ind: (0x[\da-f]+) - \((\d+) bytes?\): *([\da-f ]*)\r?\n", re.I)
REPORT, BOOT = "0x0019", "0x0020"
CCCD = ("0x001a", "0x0021")


def check(ok, label):
    if not ok:
        raise RuntimeError(label)


class Client:
    def __init__(self, proc, paced):
        self.paced = paced
        self.proc = proc
        self.buffer = ""
        self.lines = ""
        self.notices = []
        self.allowed = None

    def send(self, command):
        self.proc.stdin.write((command + "\n").encode())
        self.proc.stdin.flush()

    def expect(self, pattern, timeout=4):
        deadline = time.monotonic() + timeout
        while True:
            match = re.search(pattern, self.buffer, flags=re.I)
            if match:
                self.buffer = self.buffer[match.end():]
                return match
            left = deadline - time.monotonic()
            if left <= 0 or not self.pump(left):
                raise TimeoutError(f"waiting for {pattern}")

    def pump(self, timeout):
        if not select.select([self.proc.stdout], [], [], timeout)[0]:
            return False
        chunk = os.read(self.proc.stdout.fileno(), 8192)
        check(chunk, "btgatt-client exited")
        self.receive(chunk.decode(errors="replace"))
        return True

    def receive(self, text):
        # Parse the entire stream independently of command response matches.
        self.buffer += text
        self.lines += text
        while "\n" in self.lines:
            line, self.lines = self.lines.split("\n", 1)
            if "Handle Value Not/Ind" not in line:
                continue
            match = NOTICE.search(line + "\n")
            check(match, "malformed notification")
            handle, length, data = match.groups()
            stamp = time.monotonic()
            self.notices.append((stamp, handle, int(length)))
            print(f"{stamp:.3f} input {handle} length {length}", flush=True)
            check(handle == self.allowed, f"unexpected notification on {handle}")
            check(int(length) == 8 and bytes.fromhex(data) == bytes(8), "wrong input report")

    def wait(self, seconds):
        deadline = time.monotonic() + seconds
        while self.pump(max(0, deadline - time.monotonic())):
            if time.monotonic() >= deadline:
                break

    def notice(self):
        start = len(self.notices)
        deadline = time.monotonic() + 4
        while len(self.notices) == start:
            left = deadline - time.monotonic()
            check(left > 0 and self.pump(left), f"missing notification on {self.allowed}")

    def subscriptions(self, report, boot):
        for handle, enabled in zip(CCCD, (report, boot)):
            self.read(handle, bytes([enabled, 0]))
        print(f"CCCDs Report={report} Boot={boot}", flush=True)

    def subscribe(self, handle):
        self.send(f"register-notify {handle}")
        self.expect("Registered notify handler!")

    def read(self, handle, expected, long=False):
        if long:
            self.send(f"read-long-value {handle} 0")
        else:
            self.send(f"read-value {handle}")
        match = self.expect(r"Read value \(\d+ bytes\): ([0-9a-f ]+)\r?\n")
        check(bytes.fromhex(match[1]) == expected, f"unexpected value at {handle}")

    def write(self, handle, value, command=True):
        flag = "-w " if command else ""
        self.send(f"write-value {flag}{handle} {value:02x}")
        self.expect("Write command sent" if command else "Write successful")

        # A Write Command has no ATT response. Optionally leave time for
        # the Host to drain it before queueing a read in the same event.
        if command and self.paced:
            self.wait(0.15)


def exercise(c, secure, cycle, count):
    c.expect("GATT discovery procedures complete", timeout=15)
    # Fixture handles below are the ATT value handles, not BlueZ object indices.
    table = c.expect(r"([\s\S]*?uuid: 00002a32-)")[1]
    for service in ("1800", "1801", "180a", "180f", "1812"):
        check(f"uuid: 0000{service}-" in table, f"missing service {service}")
    for uuid in ("2a24", "2a50", "2a19", "2a4a", "2a4b", "2a4c", "2a4e", "2a22", "2a32"):
        check(f"uuid: 0000{uuid}-" in table, f"missing characteristic {uuid}")
    check(table.count("uuid: 00002a4d-") == 2, "missing report")
    check(table.count("uuid: 00002908-") == 2, "missing report reference")
    check(table.count("uuid: 00002902-") == 2, "missing CCCD")
    c.read("0x0009", b"ch592-hid-keyboard")
    c.read("0x000b", bytes.fromhex("02091292050001"))
    c.read("0x000e", bytes([100]))
    c.read("0x001b", b"\x00\x01")
    c.read("0x001e", b"\x00\x02")
    mode, control = "0x0017", "0x0015"
    inp, out, boot_in, boot_out = REPORT, "0x001d", BOOT, "0x0023"
    if secure:
        # Let the peripheral extend the supervision timeout before ECDH.
        time.sleep(2)
        c.send("get-security")
        check(int(c.expect(r"Security level: (\d+)")[1]) < 2, "need a plaintext start")
        c.send("set-security-retry n")
        c.wait(0.15)
        for request in ("read-value 0x0011", "read-value 0x0013",
                        "read-long-value 0x0013 22", f"read-value {inp}"):
            c.send(request)
            error = c.expect(r"Read request failed: [^\n]*\((0x0(?:5|f))\)")
            print(request, "denied", error[1], flush=True)
        c.write(mode, 0)
        if cycle > 1:
            c.allowed = inp
        c.send("set-security 2")
        c.expect("Setting security level 2 success")
        for _ in range(24):
            c.wait(0.25)
            c.send("get-security")
            if int(c.expect(r"Security level: (\d+)")[1]) >= 2:
                break
        else:
            raise RuntimeError("link did not encrypt")
        print("link security enabled", flush=True)
    # First cycle follows a board reset. Later cycles check the retained
    # configuration *before* this client registers either handler.
    c.subscriptions(int(secure and cycle > 1), int(secure and cycle > 1 and (count < 3 or cycle > 2)))
    c.read("0x0011", bytes.fromhex("11010000"))
    c.read("0x0013", REPORT_MAP, long=True)
    c.read(mode, b"\x01")
    # A malformed mode command must leave Report selected and ATT usable.
    c.write(mode, 2)
    c.read(mode, b"\x01")
    for handle in (inp, boot_in):
        c.read(handle, bytes(8))
    for handle in (out, boot_out):
        c.read(handle, bytes(1))
    print("discovery, Report Map, DIS, Battery and initial state passed", flush=True)
    c.allowed = inp
    c.subscribe(inp)
    if cycle == 1:
        c.subscriptions(1, 0)
        c.notice()
        c.allowed = None
        c.write(mode, 0)
        c.read(mode, b"\x00")
        c.wait(1.1)
        if secure and count >= 3:
            # Leave only Report enabled and Boot selected on disconnect.
            c.subscriptions(1, 0)
            print("Report-only subscription and silent Boot passed", flush=True)
            return
        c.allowed = inp
        c.write(mode, 1)
    c.subscribe(boot_in)
    c.subscriptions(1, 1)
    c.notice()
    c.write(out, 2, command=False)
    c.read(out, b"\x02")
    c.read(boot_out, b"\x02")
    # Start the transition just after a fresh report. A Write Command has
    # no response and an older notification may otherwise be in flight.
    c.notice()
    c.allowed = boot_in
    c.write(mode, 0)
    c.read(mode, b"\x00")
    c.notice()
    c.write(boot_out, 4)
    c.read(boot_out, b"\x04")
    c.read(out, b"\x04")
    c.notice()
    c.allowed = None
    c.write(control, 0)
    c.read(mode, b"\x00")
    c.wait(1.1)
    c.allowed = boot_in
    c.write(control, 1)
    c.notice()
    c.allowed = inp
    c.write(mode, 1)
    c.read(mode, b"\x01")
    c.notice()
    # Leave Boot mode and LED state set to check reset on the next link.
    c.allowed = boot_in
    c.write(mode, 0)
    c.read(mode, b"\x00")
    c.wait(0.1)
    print("LED writes, both notification paths, suspend and resume passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("address", help="random-static address of the test keyboard")
    parser.add_argument("--paced", action="store_true",
                        help="wait 150 ms after each ATT Write Command")
    parser.add_argument("--secure", action="store_true", help="require link encryption")
    parser.add_argument("--count", type=int, default=3)
    args = parser.parse_args()
    if args.count < 1:
        parser.error("count must be positive")
    if not re.fullmatch(r"(?i)[c-f][0-9a-f](:[0-9a-f]{2}){5}", args.address):
        parser.error("expected a random-static BLE address")
    for cycle in range(1, args.count + 1):
        print(f"cycle {cycle}", flush=True)
        command = ["stdbuf", "-oL", "-eL", "btgatt-client", "-d", args.address,
                   "-t", "random", "-s", "low", "-m", "23"]
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, bufsize=0) as proc:
            try:
                exercise(Client(proc, args.paced), args.secure, cycle, args.count)
            finally:
                proc.send_signal(signal.SIGINT)
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
        # Give Linux time to close the ACL after its last ATT socket closes.
        if cycle < args.count:
            time.sleep(4)


if __name__ == "__main__":
    main()
