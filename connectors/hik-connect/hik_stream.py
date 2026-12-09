import argparse
import asyncio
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
import hikconnect.stream as _hs

# Fix Hikvision H.264 0x2 RTP-extension wrapper:
# Wire format is [copied_nal_header (1 byte)] + AES([original_nal_header + payload]) + [clear_tail].
_orig_decrypt = _hs._decrypt


def _fixed_decrypt(au: bytes, hevc: bool, enc_type: int, key: bytes) -> bytes:
    if enc_type == 2 and not hevc:
        out = bytearray()
        pos = 0
        for start, end in _hs._nal_spans(au):
            out += au[pos:start]
            nal = bytearray(au[start:end])
            if len(nal) >= 17:
                orig_hdr = nal[0]
                _hs._decrypt_blocks(nal, 1, len(nal) - 1, enc_type, key)
                if nal[1] == orig_hdr:
                    out += nal[1:]
                else:
                    out += nal
            else:
                out += nal
            pos = end
        out += au[pos:]
        return bytes(out)
    return _orig_decrypt(au, hevc, enc_type, key)


_hs._decrypt = _fixed_decrypt


async def run(
    username: str,
    password: str,
    serial: str,
    channel: int,
    quality: str,
    verification_code: str | None,
    port: int,
) -> None:
    clients: set[asyncio.StreamWriter] = set()

    async def handle_client(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        try:
            # Read HTTP request headers
            while True:
                line = await reader.readline()
                if not line or line == b"\r\n":
                    break
            writer.write(
                b"HTTP/1.1 200 OK\r\n"
                b"Content-Type: video/mp2t\r\n"
                b"Connection: close\r\n\r\n"
            )
            await writer.drain()
            clients.add(writer)
            while not reader.at_eof():
                data = await reader.read(1024)
                if not data:
                    break
        except Exception:
            pass
        finally:
            clients.discard(writer)
            try:
                writer.close()
            except Exception:
                pass

    server = await asyncio.start_server(handle_client, "127.0.0.1", port)
    api = HikConnect()
    ff_proc: asyncio.subprocess.Process | None = None
    pump_task: asyncio.Task[None] | None = None

    async def pump_ffmpeg_stdout(stdout: asyncio.StreamReader) -> None:
        while True:
            chunk = await stdout.read(16384)
            if not chunk:
                break
            dead = []
            for w in list(clients):
                try:
                    w.write(chunk)
                    await w.drain()
                except Exception:
                    dead.append(w)
            for w in dead:
                clients.discard(w)

    try:
        await api.login(username, password)
        main_stream = quality == "main"
        code = verification_code if verification_code else None

        async for frame in api.live_stream(
            serial, channel, main_stream=main_stream, verification_code=code
        ):
            if ff_proc is None:
                if not frame.keyframe:
                    continue
                in_fmt = "hevc" if frame.codec == "h265" else "h264"
                ff_proc = await asyncio.create_subprocess_exec(
                    "ffmpeg",
                    "-loglevel",
                    "error",
                    "-fflags",
                    "+nobuffer",
                    "-flags",
                    "low_delay",
                    "-probesize",
                    "32768",
                    "-analyzeduration",
                    "500000",
                    "-f",
                    in_fmt,
                    "-i",
                    "pipe:0",
                    "-c:v",
                    "copy",
                    "-flush_packets",
                    "1",
                    "-f",
                    "mpegts",
                    "pipe:1",
                    stdin=asyncio.subprocess.PIPE,
                    stdout=asyncio.subprocess.PIPE,
                )
                assert ff_proc.stdout is not None
                pump_task = asyncio.create_task(pump_ffmpeg_stdout(ff_proc.stdout))

            if ff_proc.stdin is None or ff_proc.returncode is not None:
                break
            ff_proc.stdin.write(frame.data)
            await ff_proc.stdin.drain()
    finally:
        if pump_task:
            pump_task.cancel()
        if ff_proc is not None:
            try:
                if ff_proc.stdin:
                    ff_proc.stdin.close()
            except Exception:
                pass
            try:
                ff_proc.terminate()
            except Exception:
                pass
        server.close()
        await api.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--username", required=True)
    parser.add_argument("--password", required=True)
    parser.add_argument("--serial", required=True)
    parser.add_argument("--channel", type=int, default=1)
    parser.add_argument("--quality", choices=["sub", "main"], default="sub")
    parser.add_argument("--code", default="")
    parser.add_argument("--port", type=int, required=True)
    args = parser.parse_args()
    try:
        asyncio.run(
            run(
                args.username,
                args.password,
                args.serial,
                args.channel,
                args.quality,
                args.code,
                args.port,
            )
        )
    except KeyboardInterrupt:
        pass
    except Exception as exc:
        print(f"hik_stream error: {exc}", file=sys.stderr)
        sys.exit(1)
