import json
import socket
import struct
import sys
import threading
from pathlib import Path

output = threading.Lock()
count_lock = threading.Lock()
blocks = {}
endpoint = None
notices = None


def send(message):
    with output:
        print(json.dumps(message), flush=True)


def increment(block):
    with count_lock:
        block["count"] += 1
        block["seq"] += 1
        send({"type": "block.action", "block_id": block["id"], "seq": block["seq"],
              "action": {"type": "checkpoint"}})


def receive(stream):
    header = stream.read(5)
    if not header:
        return None, None
    kind, length = struct.unpack(">BI", header)
    if length > 1024 * 1024:
        raise ValueError("oversized data frame")
    data = stream.read(length)
    if len(data) != length:
        raise EOFError("incomplete data frame")
    return kind, data if kind == 1 else json.loads(data)


def packet(sock, kind, value):
    payload = value if kind == 1 else json.dumps(value).encode()
    sock.sendall(struct.pack(">BI", kind, len(payload)) + payload)


def close(sock, code, count):
    packet(sock, 2, {"type": "closed", "payload": {"code": code, "count": count}})


def data(frame, block, sock):
    with sock, sock.makefile("rb") as stream:
        if frame["ref"] == "details":
            details = {name: frame[name] for name in (
                "block_id", "stream_id", "client_id", "nonce", "subprotocol"
            )}
            answer = json.dumps(details).encode()
            packet(sock, 1, answer)
            close(sock, "ok", len(answer))
            return
        if frame["ref"] != "count":
            close(sock, "ref_not_found", 0)
            return
        if frame["subprotocol"] != "paneflow.data.bytes.v1":
            close(sock, "subprotocol_not_supported", 0)
            return
        while True:
            kind, value = receive(stream)
            if kind is None or (kind == 2 and value["type"] == "cancel"):
                return
            if kind == 2 and value["type"] == "input_end":
                break
            if kind == 1:
                for value in filter(lambda byte: byte == ord("+"), value):
                    increment(block)
        with count_lock:
            answer = str(block["count"]).encode()
        packet(sock, 1, answer)
        packet(sock, 2, {"type": "output_end", "payload": {"count": len(answer)}})
        close(sock, "ok", len(answer))


def terminal(frame, block, sock):
    size = frame["size"]
    dark = (frame.get("theme") or {}).get("dark", True)
    closed = threading.Event()
    animation = threading.Event()

    def draw():
        tick = 0
        while not closed.is_set():
            with count_lock:
                count = block["count"]
            mode = "dark" if dark else "light"
            columns, rows = size["columns"], size["rows"]
            image = f"\x1b[?1000h\x1b[?1006h\x1b[2J\x1b[HCount {count}\r\nSize {columns}x{rows} {mode}\r\nTick {tick}\r\n"
            try:
                packet(sock, 1, image.encode())
            except OSError:
                return
            if not animation.wait(0.1):
                tick += 1
            animation.clear()

    painter = threading.Thread(target=draw)
    painter.start()
    try:
        with sock.makefile("rb") as stream:
            while True:
                kind, value = receive(stream)
                if kind is None:
                    return
                if kind == 1:
                    for byte in value:
                        if byte == ord("x"):
                            increment(block)
                    if value.startswith(b"\x1b[<0;") and value.endswith(b"M"):
                        increment(block)
                elif value["type"] == "terminal":
                    event = value["payload"]
                    if event["type"] == "resize":
                        size = event["payload"]
                    elif event["type"] == "theme":
                        dark = event["payload"]["dark"]
                animation.set()
    finally:
        closed.set()
        animation.set()
        sock.close()
        painter.join()


def open_stream(frame, service):
    block = blocks[frame["block_id"]]
    sock = socket.create_connection(endpoint, timeout=8)
    sock.settimeout(None)
    key = {name: frame[name] for name in ("block_id", "stream_id", "token")}
    sock.sendall((json.dumps(key) + "\n").encode())

    def serve():
        try:
            service(frame, block, sock)
        except (OSError, EOFError):
            sock.close()

    threading.Thread(target=serve, daemon=True).start()


for line in sys.stdin:
    frame = json.loads(line)
    kind = frame["type"]
    if kind == "hello":
        host, port = frame["data_endpoint"].rsplit(":", 1)
        endpoint = host, int(port)
        if frame.get("settings", {}).get("record_notices", False):
            notices = Path(frame["state_dir"]) / "notices.jsonl"
        send({"type": "welcome", "api_revision": frame["api_revision"], "creators": [{
            "name": "python_counter", "title": "Python Counter", "data_streams": True,
            "flavors": [{"name": "plain", "ui": ["terminal"], "open": [
                {"types": ["text/plain", "text/markdown"], "rank": "fallback"}
            ]}],
        }]})
        continue
    if kind == "shutdown":
        send({"type": "stopping"})
        break
    if kind == "block.event":
        event = frame["event"]
        if notices is not None and event["type"] in ("block_created", "session_attached", "client_connected",
                             "client_connection_changed", "client_disconnected",
                             "owner_changed", "block_closed"):
            with notices.open("a", encoding="utf-8") as log:
                print(json.dumps(event), file=log)
        if event["type"] == "mouse" and event["payload"]["action"] == "press":
            increment(blocks[frame["block_id"]])
        send({"type": "ack", "block_id": frame["block_id"], "seq": frame["seq"]})
        continue
    if kind in ("ack", "cancel"):
        continue
    try:
        if kind in ("block.create", "block.restore"):
            count = int((Path(frame["dir"]) / "count").read_text()) if "dir" in frame else 0
            blocks[frame["block_id"]] = {"id": frame["block_id"], "count": count, "seq": 0}
        elif kind == "block.snapshot":
            block = blocks[frame["block_id"]]
            with count_lock:
                (Path(frame["dir"]) / "count").write_text(str(block["count"]))
        elif kind == "block.close":
            blocks.pop(frame["block_id"], None)
        elif kind == "terminal.open":
            open_stream(frame, terminal)
        elif kind == "data.open":
            open_stream(frame, data)
        send({"type": "reply", "id": frame["id"], "result": None})
    except (OSError, ValueError, KeyError) as error:
        storage = kind == "block.snapshot" and isinstance(error, OSError)
        send({"type": "reply", "id": frame["id"],
              "error": {"code": "storage_error" if storage else "plugin_error",
                        "message": str(error)}})
