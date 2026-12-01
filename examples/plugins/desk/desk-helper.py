"""Bluetooth side of the Desk plugin (oppas; ported from the noctalia one).

Runs under the python of the mise-installed `idasen` tool (it brings bleak and
pyyaml) and shares its config, ~/.config/idasen/idasen.yaml, so the CLI and the
bar agree on the MAC address and the sit/stand heights.

Every command prints exactly one JSON object on stdout:

    probe [seconds]   -> {ok, seen, rssi}       passive scan for the desk's advert
    height            -> {ok, height}           connect and read the height
    move <name|m>     -> {ok, height, target, stopped}
                         connect and move to a position; while moving, lines of
                         {progress: true, height} as the desk reports its height.
                         SIGTERM (or SIGINT) stops the desk where it is.
    save <name>       -> {ok, height}           store the current height as a position
    config            -> {ok, mac, positions}
"""

import asyncio
import json
import os
import signal
import sys

import yaml
from bleak import BleakScanner
from dbus_fast import BusType, Message, MessageType
from dbus_fast.aio import MessageBus
from idasen import IdasenDesk

CONFIG_PATH = os.path.join(
    os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config"), "idasen", "idasen.yaml"
)


def emit(**data):
    print(json.dumps(data), flush=True)


def load_config():
    with open(CONFIG_PATH) as f:
        config = yaml.safe_load(f) or {}
    if not config.get("mac_address"):
        raise RuntimeError(f"no mac_address in {CONFIG_PATH}")
    return config


async def drop_stale_connection(mac):
    # BlueZ keeps an LE link up after the process that opened it dies (a helper
    # killed by its timeout) or when the desk is connected from the BT menu.
    # The desk then stops advertising, and both the probe and bleak's
    # connect-by-address scan miss it, so drop that link before every job.
    bus = await MessageBus(bus_type=BusType.SYSTEM).connect()
    try:
        reply = await bus.call(Message(
            destination="org.bluez", path="/",
            interface="org.freedesktop.DBus.ObjectManager", member="GetManagedObjects",
        ))
        if reply.message_type == MessageType.ERROR:
            return False
        for path, ifaces in reply.body[0].items():
            dev = ifaces.get("org.bluez.Device1")
            if not dev or dev["Address"].value.upper() != mac.upper():
                continue
            if not dev["Connected"].value:
                return False
            await bus.call(Message(
                destination="org.bluez", path=path,
                interface="org.bluez.Device1", member="Disconnect",
            ))
            await asyncio.sleep(1.0)  # give the desk a moment to start advertising again
            return True
        return False
    finally:
        bus.disconnect()


async def probe(mac, seconds):
    # The desk only advertises while nothing is connected to it, so "not seen"
    # means out of range or busy with another device (a phone).
    found = asyncio.Event()
    best = {}

    def on_advert(device, adv):
        if device.address.upper() == mac.upper():
            best["rssi"] = max(adv.rssi, best.get("rssi", -999))
            found.set()

    async with BleakScanner(detection_callback=on_advert):
        try:
            await asyncio.wait_for(found.wait(), seconds)
            await asyncio.sleep(0.6)  # a few more adverts to smooth one weak reading
        except asyncio.TimeoutError:
            pass
    return {"seen": "rssi" in best, "rssi": best.get("rssi")}


async def move_stoppable(desk, target):
    # Reports the height as the desk goes (its own notifications, so nothing is polled
    # alongside the move), and stops it cleanly on SIGTERM: the move loop ends and the
    # stop commands go out before the connection closes.
    stop = asyncio.Event()
    loop = asyncio.get_running_loop()
    for sig in (signal.SIGTERM, signal.SIGINT):
        loop.add_signal_handler(sig, stop.set)

    async def report(height, _speed):
        emit(progress=True, height=round(height, 4))

    try:
        await desk.monitor(report)
    except Exception:  # noqa: BLE001 - progress is a nicety; the move goes on without it
        pass
    move = asyncio.create_task(desk.move_to_target(float(target)))
    stopper = asyncio.create_task(stop.wait())
    await asyncio.wait({move, stopper}, return_when=asyncio.FIRST_COMPLETED)
    stopped = stop.is_set() and not move.done()
    if stopped:
        await desk.stop()
    stopper.cancel()
    if move.done() and not move.cancelled() and move.exception() and not stopped:
        raise move.exception()
    return {"height": round(await desk.get_height(), 4), "target": float(target), "stopped": stopped}


async def run(argv):
    cmd = argv[0] if argv else ""
    config = load_config()
    mac = config["mac_address"]
    positions = config.get("positions") or {}

    if cmd == "config":
        return {"mac": mac, "positions": positions}

    if cmd in ("probe", "height", "move", "save"):
        try:
            await drop_stale_connection(mac)
        except Exception:  # noqa: BLE001 - best effort; the job reports its own failure
            pass

    if cmd == "probe":
        seconds = float(argv[1]) if len(argv) > 1 else 5.0
        return await probe(mac, seconds)

    if cmd == "height":
        async with IdasenDesk(mac) as desk:
            return {"height": round(await desk.get_height(), 4)}

    if cmd == "move":
        if len(argv) < 2:
            raise RuntimeError("move needs a position name or a height in meters")
        name = argv[1]
        target = positions.get(name)
        if target is None:
            target = float(name)
        async with IdasenDesk(mac) as desk:
            return await move_stoppable(desk, target)

    if cmd == "save":
        if len(argv) < 2:
            raise RuntimeError("save needs a position name")
        async with IdasenDesk(mac) as desk:
            height = round(await desk.get_height(), 4)
        config.setdefault("positions", {})[argv[1]] = height
        with open(CONFIG_PATH, "w") as f:
            yaml.dump(config, f)
        return {"height": height, "positions": config["positions"]}

    raise RuntimeError("usage: desk-helper probe|height|move|save|config")


def main():
    argv = sys.argv[1:]
    limit = 55 if argv[:1] == ["move"] else 25
    try:
        result = asyncio.run(asyncio.wait_for(run(argv), limit))
        emit(ok=True, **result)
    except asyncio.TimeoutError:
        emit(ok=False, error="timed out talking to the desk")
        sys.exit(1)
    except Exception as e:  # noqa: BLE001 - report anything as JSON to the shell
        emit(ok=False, error=str(e) or type(e).__name__)
        sys.exit(1)


if __name__ == "__main__":
    main()
