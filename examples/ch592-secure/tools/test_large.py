"""Offline checks of the secure CH592 large-value client."""

import sys
import unittest
from types import SimpleNamespace
from unittest.mock import AsyncMock, MagicMock, patch

import large


class Load(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.device = SimpleNamespace(details={"props": {"Paired": True, "Bonded": True}})
        bleak = MagicMock()
        bleak.BleakScanner.find_device_by_filter = AsyncMock(return_value=self.device)
        self.client = bleak.BleakClient.return_value.__aenter__.return_value
        self.client.services = MagicMock()
        self.client.is_connected = True
        self.client.services.get_service.return_value.get_characteristic.return_value.properties = (
            "read", "write", "notify"
        )
        self.client.pair = AsyncMock()
        self.client.start_notify = AsyncMock()
        self.client.stop_notify = AsyncMock()
        self.client.write_gatt_char = AsyncMock(side_effect=self.write)
        self.client.read_gatt_char = AsyncMock(side_effect=lambda _: self.value)
        self.value = bytes(244)
        self.deliveries = 1
        self.corrupt = False
        for ctx in (patch.dict(sys.modules, bleak=bleak), patch.object(large.asyncio, "sleep", AsyncMock())):
            ctx.start()
            self.addCleanup(ctx.stop)

    async def write(self, uuid, data, response):
        self.assertEqual(uuid, large.VALUE)
        self.assertTrue(response)
        self.assertEqual(len(data), 244)
        self.value = data
        sub = self.client.start_notify.await_args
        self.assertEqual(sub.kwargs["bluez"], {"use_start_notify": False})
        for _ in range(self.deliveries):
            sub.args[1](None, data[:-1] if self.corrupt else data)

    async def test_pair_then_reconnect_preserves_value(self):
        props = self.device.details["props"]
        props.update(Paired=False, Bonded=False)
        self.client.pair.side_effect = lambda: props.update(Paired=True, Bonded=True)
        await large.exercise("fixture", 2, True, 0)
        self.client.pair.assert_awaited_once()
        self.assertEqual(self.value, large.pattern(2))
        self.assertEqual(self.client.start_notify.await_count, 2)
        self.assertEqual(self.client.stop_notify.await_count, 2)

    async def test_active_transfer_continues_until_budget(self):
        with patch.object(large, "time", SimpleNamespace(monotonic=iter([0, 0.9, 1.1]).__next__)):
            await large.exercise("fixture", 1, False, 1)
        self.assertEqual(self.value, large.pattern(2))
        self.client.pair.assert_not_awaited()

    async def test_rejects_extra_notification(self):
        self.deliveries = 2
        with self.assertRaisesRegex(RuntimeError, "extra notification"):
            await large.exercise("fixture", 1, False, 0)

    async def test_rejects_partial_read(self):
        self.client.read_gatt_char.side_effect = [bytes(244), large.pattern(1)[:-1]]
        with self.assertRaisesRegex(RuntimeError, "wrong readback"):
            await large.exercise("fixture", 1, False, 0)

    async def test_refuses_silent_repair(self):
        self.device.details["props"]["Bonded"] = False
        with self.assertRaisesRegex(RuntimeError, "missing saved"):
            await large.exercise("fixture", 1, False, 0)

    async def test_refuses_reenrollment(self):
        with self.assertRaisesRegex(RuntimeError, "expected a fresh"):
            await large.exercise("fixture", 1, True, 0)
        self.client.pair.assert_not_awaited()

    async def test_rejects_corrupt_notification(self):
        self.corrupt = True
        with self.assertRaisesRegex(RuntimeError, "wrong notification"):
            await large.exercise("fixture", 1, False, 0)

    async def test_unexpected_disconnect_fails_run(self):
        self.client.is_connected = False
        with self.assertRaisesRegex(RuntimeError, "unexpected disconnect"):
            await large.exercise("fixture", 1, False, 0)
