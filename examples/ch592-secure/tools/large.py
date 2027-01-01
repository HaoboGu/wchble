"""Verify encrypted, fragmented CH592 GATT transactions using Linux BlueZ."""
import argparse
import asyncio
import time

SERVICE = "00001000-b0cd-11ec-871f-d45ddf138840"
VALUE = "00001001-b0cd-11ec-871f-d45ddf138840"


def pattern(n):
    return n.to_bytes(4, "little") + bytes((n + i) & 255 for i in range(240))


async def exercise(address, count, pair, seconds):
    from bleak import BleakClient, BleakScanner

    n = 0
    previous = bytes(244)
    for index in range(count):
        device = await BleakScanner.find_device_by_filter(
            lambda d, a: d.address.upper() == address.upper() and a.local_name == "ch592-dle",
            timeout=10,
        )
        if device is None:
            raise RuntimeError("missing CH592 DLE advertiser")
        props = device.details["props"]
        if pair and index == 0:
            if props.get("Paired") or props.get("Bonded"):
                raise RuntimeError("expected a fresh BlueZ peer")
        elif not (props.get("Paired") and props.get("Bonded")):
            raise RuntimeError("missing saved BlueZ bond")
        async with BleakClient(device, timeout=12) as client:
            service = client.services.get_service(SERVICE)
            char = service.get_characteristic(VALUE) if service else None
            if char is None or not {"read", "write", "notify"}.issubset(char.properties):
                raise RuntimeError("missing secure DLE GATT properties")
            if pair and not index:
                await asyncio.sleep(2)
                await client.pair()
                print("paired", flush=True)
            await asyncio.sleep(0.6)
            initial = await client.read_gatt_char(VALUE)
            if initial != previous:
                raise RuntimeError(f"initial value mismatch, length={len(initial)}")
            # AcquireNotify keeps callbacks distinct from BlueZ read results.
            queue = asyncio.Queue()
            await client.start_notify(
                VALUE, lambda _, data: queue.put_nowait(bytes(data)),
                bluez={"use_start_notify": False},
            )
            print(f"cycle={index + 1} initial={len(initial)}", flush=True)
            start = time.monotonic()
            while True:
                n += 1
                value = pattern(n)
                await client.write_gatt_char(VALUE, value, response=True)
                if await asyncio.wait_for(queue.get(), 3) != value:
                    raise RuntimeError(f"wrong notification {n}")
                if await client.read_gatt_char(VALUE) != value:
                    raise RuntimeError(f"wrong readback {n}")
                previous = value
                elapsed = time.monotonic() - start
                if n % 50 == 0 or elapsed >= seconds:
                    print(f"verified={n} elapsed={elapsed:.3f}", flush=True)
                if elapsed >= seconds:
                    break
            if not client.is_connected:
                raise RuntimeError(f"unexpected disconnect after exchange {n}")
            await client.stop_notify(VALUE)
            await asyncio.sleep(0.3)
            if not queue.empty():
                raise RuntimeError("extra notification")
        await asyncio.sleep(0.8)
    print(f"passed {count} connections and {n} exchanges")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--address", required=True)
    parser.add_argument("--count", type=int, default=1)
    parser.add_argument("--pair", action="store_true", help="enroll a fresh board on the first connection")
    parser.add_argument("--seconds", type=int, default=0, help="minimum active time per connection, zero runs one exchange")
    args = parser.parse_args()
    if args.count < 1 or args.seconds < 0:
        parser.error("expected a positive count and nonnegative seconds")
    asyncio.run(exercise(args.address, args.count, args.pair, args.seconds))
