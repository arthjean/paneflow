import json
import os
from pathlib import Path
import sys
import subprocess
import time


def send(frame):
    print(json.dumps(frame), flush=True)


hello = json.loads(sys.stdin.readline())
assert hello["type"] == "hello"
assert Path(hello["scratch_dir"]).is_dir()
assert "PANEFLOW_HOME" not in os.environ
state = Path(hello["state_dir"])
state.joinpath("started.tmp").write_text(str(os.getpid()))
state.joinpath("started.tmp").replace(state / "process")
if hello["name"] == "starting":
    for _ in sys.stdin:
        pass
    sys.exit(0)
revision = int(sys.argv[1])
if revision == 0:
    revision = hello["api_revision"]
assert hello["settings"] == {"test": True}
assert hello["paneflow_version"]
assert hello["sessions_saved"] is True
assert os.environ["PANEFLOW_PLUGIN_FIXTURE"] == "counter"
started_before = state.joinpath("hello").exists()
state.joinpath("hello").write_text(json.dumps(hello))
if hello["name"] in ("stubborn", "crash-check"):
    child = subprocess.Popen([
        sys.executable, "-c",
        """
from pathlib import Path
import sys
import time

for _ in range(1200):
    if Path(sys.argv[1]).exists():
        break
    time.sleep(0.1)
""",
        str(state / "end-fixture"),
    ])
    state.joinpath("descendant").write_text(str(child.pid))
send({
    "type": "welcome",
    "api_revision": revision,
    "version": "fixture-v1",
    "creators": [{
        "name": "plugin_counter",
        "title": "Plugin counter",
        "description": "Adds numbers.",
        "flavors": [{
            "name": "plain",
            "title": "Plain counter",
            "description": "A counter with no display.",
            "drag": True,
            "drop": ["file"],
            "ui": ["abacus"],
            "options_schema": {"type": "object", "properties": {"from": {"type": "integer"}}},
        }],
        "api": {
            "methods": {"add": {
                "input_schema": {"type": "object"},
                "output_schema": {"type": "integer"},
            }},
            "events": {"counted": {"type": "object"}},
        },
    }],
})
blocks = {}
sequence = 0
authorized_denials = set()
pending_acks = {}
event_sequences = {}
waiting = None


def action(block, kind, body):
    global sequence
    sequence += 1
    pending_acks[sequence] = block
    send({
        "type": "block.action", "block_id": block, "seq": sequence,
        "action": {"type": kind, "payload": body},
    })


for text in sys.stdin:
    message = json.loads(text)
    kind = message["type"]
    block = message.get("block_id")
    result = None
    if kind == "block.create":
        assert message["session_id"]
        if not started_before:
            assert message["caller"]["principal"]["kind"]
        blocks[block] = message.get("options", {}).get("from", 0)
        action(block, "api", {"target": block, "method": "status", "id": 17, "args": {}})
    elif kind == "block.restore":
        blocks[block] = int(Path(message["dir"], "count").read_text())
        action(block, "api", {"target": block, "method": "status", "id": 17, "args": {}})
    elif kind == "block.call":
        assert message["caller"]["principal"]["kind"]
        assert block in authorized_denials
        assert not pending_acks
        assert message["caller"]["client_id"]
        change = message["args"]["by"]
        if change == -10:
            os._exit(23)
        if change == -11:
            waiting = message["id"]
            continue
        if change == -12:
            send({"type": "block.fault", "block_id": block, "message": "the counter stopped", "stack": "count:1"})
            send({"type": "reply", "id": message["id"], "error": {"code": "fault", "message": "the counter stopped"}})
            continue
        if change == -13:
            for _ in range(21):
                send({"type": "fixture.noop"})
            continue
        if change == -1:
            send({"type": "reply", "id": message["id"], "error": {
                "code": "out_of_range", "message": "the counter only goes up",
            }})
            continue
        if change == -2:
            waiting = message["id"]
            continue
        if change == -3:
            send({"type": "bye", "reason": "the counter retired"})
            break
        blocks[block] += change
        result = blocks[block]
        action(block, "event", {"name": "counted", "payload": {"count": result}})
        action(block, "checkpoint", {})
    elif kind == "ping":
        pass
    elif kind == "block.snapshot" and state.joinpath("unsaved").exists():
        state.joinpath("asked").write_text(block)
        send({"type": "reply", "id": message["id"], "error": {
            "code": state.joinpath("unsaved").read_text(), "message": "the count is not saved",
        }})
        continue
    elif kind == "block.snapshot":
        Path(message["dir"], "count").write_text(str(blocks[block]))
    elif kind == "block.close":
        del blocks[block]
        state.joinpath("closed").write_text(block)
    elif kind == "shutdown":
        if hello["name"] == "stubborn":
            continue
        state.joinpath("stopped").write_text("yes")
        send({"type": "bye"})
        break
    elif kind == "block.event":
        assert block in blocks
        assert message["seq"] == event_sequences.get(block, 0) + 1
        event_sequences[block] = message["seq"]
        event = message["event"]
        if event["type"] == "focus" and event["payload"]["action"] == "in":
            state.joinpath("focused").write_text(block)
        if event["type"] == "api_response":
            body = event["payload"]
            assert body["id"] == 17 and body["result"] is None and body["error"]
            authorized_denials.add(block)
        send({"type": "ack", "block_id": block, "seq": message["seq"]})
        continue
    elif kind == "ack":
        assert pending_acks.pop(message["seq"]) == block
        continue
    elif kind == "cancel":
        assert waiting == message["id"] and message["cause"] == "abandoned"
        state.joinpath("canceled").write_text(message["cause"])
        continue
    else:
        raise ValueError(kind)
    send({"type": "reply", "id": message["id"], "result": result})


if hello["name"] == "crash-check":
    for _ in range(1200):
        if state.joinpath("end-fixture").exists():
            break
        time.sleep(0.1)
