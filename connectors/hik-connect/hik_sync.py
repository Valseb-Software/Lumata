import argparse
import asyncio
import json
import ssl
import sys
import certifi

_orig_ssl_ctx = ssl.create_default_context


def _certifi_ssl_ctx(*args, **kwargs):
    if not kwargs.get("cafile") and not kwargs.get("capath") and not kwargs.get("cadata"):
        kwargs["cafile"] = certifi.where()
    return _orig_ssl_ctx(*args, **kwargs)


ssl.create_default_context = _certifi_ssl_ctx

from hikconnect.api import HikConnect


async def run(username: str, password: str) -> None:
    api = HikConnect()
    try:
        await api.login(username, password)
        result = []
        async for dev in api.get_devices():
            serial = dev.get("serial") or ""
            name = dev.get("name") or serial
            cams = []
            if serial:
                try:
                    cams = [cam async for cam in api.get_cameras(serial)]
                except Exception:
                    cams = []
            total_channels = len(cams) if cams else 1
            result.append({
                "name": name,
                "serialNumber": serial,
                "totalChannels": max(1, total_channels),
                "model": dev.get("type", ""),
                "online": bool(dev.get("is_online", True)),
            })
        print(json.dumps(result))
    finally:
        await api.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--username", required=True)
    parser.add_argument("--password", required=True)
    args = parser.parse_args()
    try:
        asyncio.run(run(args.username, args.password))
    except Exception as exc:
        print(json.dumps({"error": str(exc)}), file=sys.stderr)
        sys.exit(1)
