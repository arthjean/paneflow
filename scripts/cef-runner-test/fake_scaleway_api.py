"""A fake of the Scaleway Instance and Block Storage APIs for the CEF runner tests.

The real, pinned scw CLI talks to it through SCW_API_URL, so the tests exercise
the CLI's own argument parsing and deletion flow against instances, volumes and
IPs whose states and failures they choose.

  fake_scaleway_api.py serve <state.json> <port-file>
  fake_scaleway_api.py seed <state.json> <spec>...
      server:<id>,<run-tag>,<state>,<age-hours>   an instance with an SBS root
                                                  volume and a flexible IP
      orphan:<volume-id>,<age-hours>,<tag>[,<tag>]  a detached volume
      ip:<ip-id>,<tag>[,<tag>]                    a detached flexible IP
      fault:<name>=<count>                        fail the next <count> calls:
          server_delete_error, volume_delete_error, stays_starting, start_error,
          out_of_stock, quota_exceeded
  fake_scaleway_api.py left <state.json> <tag>
      print what is still tagged <tag>, or "none"
"""

import json
import re
import sys
import threading
import uuid
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

LOCK = threading.Lock()


def not_found(resource, resource_id):
    return 404, {"message": "resource is not found", "type": "not_found",
                 "resource": resource, "resource_id": resource_id}


def stamp(hours_ago):
    created = datetime.now(timezone.utc) - timedelta(hours=float(hours_ago))
    return created.strftime("%Y-%m-%dT%H:%M:%S.%f+00:00")


def fault(state, key):
    faults = state.setdefault("faults", {})
    if faults.get(key, 0):
        faults[key] -= 1
        return True
    return False


def server_view(server):
    view = dict(server)
    view.setdefault("commercial_type", "COMPUTE3-X32C-64G")
    view.setdefault("allowed_actions", ["poweroff", "terminate", "reboot"])
    view.setdefault("zone", "fr-par-2")
    view.setdefault("project", "22222222-2222-2222-2222-222222222222")
    view.setdefault("organization", "44444444-4444-4444-4444-444444444444")
    return view


def volume_view(volume):
    view = dict(volume)
    view.setdefault("type", "sbs_15k")
    view.setdefault("zone", "fr-par-2")
    view.setdefault("size", 300000000000)
    view.setdefault("project_id", "22222222-2222-2222-2222-222222222222")
    view.setdefault("references", [])
    return view


def route(state, method, path, query, raw):
    servers = state.setdefault("servers", {})
    volumes = state.setdefault("volumes", {})
    ips = state.setdefault("ips", {})
    first_page = query.get("page", ["1"])[0] == "1"
    if re.fullmatch(r"/instance/v1/zones/[^/]+/products/servers", path):
        offer = {"arch": "x86_64", "ncpus": 32, "ram": 68719476736, "end_of_service": False,
                 "volumes_constraint": {"min_size": 0, "max_size": 0},
                 "per_volume_constraint": {"l_ssd": {"min_size": 0, "max_size": 0}},
                 "capabilities": {"block_storage": True}, "network": {"sum_internal_bandwidth": 8000000000}}
        offers = {"COMPUTE3-X32C-64G": offer, "POP2-HC-32C-64G": offer}
        return 200, {"servers": offers if first_page else {}, "total_count": len(offers)}
    if path == "/marketplace/v2/local-images":
        image = {"id": "img-noble", "label": "ubuntu_noble", "zone": "fr-par-2", "arch": "x86_64",
                 "type": "instance_sbs", "compatible_commercial_types": ["COMPUTE3-X32C-64G", "POP2-HC-32C-64G"]}
        return 200, {"local_images": [image] if first_page else [], "total_count": 1}
    if re.fullmatch(r"/instance/v1/zones/[^/]+/images/img-noble", path):
        return 200, {"image": {"id": "img-noble", "name": "Ubuntu 24.04 Noble Numbat", "arch": "x86_64",
                               "zone": "fr-par-2", "state": "available", "extra_volumes": {},
                               "root_volume": {"id": "snap-noble", "volume_type": "sbs_snapshot",
                                               "size": 10000000000, "name": "noble"}}}
    if re.fullmatch(r"/instance/v1/zones/[^/]+/servers", path) and method == "GET":
        tags = [tag for tag in query.get("tags", [""])[0].split(",") if tag]
        found = [server_view(s) for s in servers.values() if all(t in s["tags"] for t in tags)]
        found = found if first_page else []
        return 200, {"servers": found, "total_count": len(found)}
    match = re.fullmatch(r"/instance/v1/zones/([^/]+)/servers", path)
    if match and method == "POST":
        body = json.loads(raw or "{}")
        if fault(state, "quota_exceeded"):
            return 403, {"message": "quota(s) exceeded for this resource", "type": "quotas_exceeded",
                         "details": [{"resource": body.get("commercial_type"), "quota": 1, "current": 1}]}
        state.setdefault("created", []).append(dict(body, zone=match.group(1)))
        server_id, volume_id = str(uuid.uuid4()), str(uuid.uuid4())
        public_ips = []
        for ip_id in (body.get("public_ips") or []) + ([body["public_ip"]] if body.get("public_ip") else []):
            if ip_id not in ips:
                return 404, {"message": "resource is not found", "type": "not_found",
                             "resource": "instance_ip", "resource_id": ip_id}
            ips[ip_id].update(server={"id": server_id}, state="attached")
            public_ips.append({"id": ip_id, "address": ips[ip_id]["address"], "dynamic": False,
                               "state": "attached", "family": "inet", "provisioning_mode": "manual"})
        servers[server_id] = {
            "id": server_id, "name": body.get("name"), "state": "stopped", "tags": body.get("tags", []),
            "creation_date": stamp(0), "commercial_type": body.get("commercial_type"),
            "volumes": {"0": {"id": volume_id, "volume_type": "sbs_volume", "zone": "fr-par-2"}},
            "public_ips": public_ips, "public_ip": public_ips[0] if public_ips else None,
            "dynamic_ip_required": body.get("dynamic_ip_required", False),
        }
        volumes[volume_id] = {"id": volume_id, "name": f"{body.get('name')}-root", "tags": [], "status": "in_use",
                              "references": [{"product_resource_id": server_id}], "created_at": stamp(0)}
        return 201, {"server": server_view(servers[server_id])}
    match = re.fullmatch(r"/instance/v1/zones/[^/]+/servers/([^/]+)/user_data/([^/]+)", path)
    if match:
        if match.group(1) not in servers:
            return not_found("instance_server", match.group(1))
        servers[match.group(1)].setdefault("user_data", {})[match.group(2)] = raw
        return 204, {}
    match = re.fullmatch(r"/instance/(v1|v2alpha1)/zones/[^/]+/servers/([^/]+)", path)
    if match:
        server = servers.get(match.group(2))
        if server is None:
            return not_found("instance_server", match.group(2))
        if method == "GET":
            if server["state"] == "stopping":
                server["state"] = "stopped"
            elif server["state"] == "starting" and not fault(state, "stays_starting"):
                server["state"] = "running"
            if match.group(1) == "v2alpha1":
                return 200, dict(server_view(server), volumes=list(server["volumes"].values()))
            return 200, {"server": server_view(server)}
        if method == "DELETE":
            if fault(state, "server_delete_error"):
                return 500, {"message": "internal error", "type": "internal_error"}
            if server["state"] not in ("stopped", "stopped in place"):
                return 400, {"message": "instance must be stopped", "type": "precondition_failed"}
            del servers[match.group(2)]
            for volume in server["volumes"].values():
                if volume["id"] in volumes:
                    volumes[volume["id"]].update(status="available", references=[])
            for ip in server.get("public_ips", []):
                if ip["id"] in ips:
                    ips[ip["id"]]["server"] = None
            return 204, {}
    match = re.fullmatch(r"/instance/v(?:1|2alpha1)/zones/[^/]+/servers/([^/]+)/(action|start)", path)
    if match and method == "POST":
        server = servers.get(match.group(1))
        if server is None:
            return not_found("instance_server", match.group(1))
        action = "poweron" if match.group(2) == "start" else json.loads(raw or "{}").get("action")
        if action in ("poweroff", "stop_in_place"):
            server["state"] = "stopping"
        elif action == "poweron":
            if fault(state, "out_of_stock"):
                return 503, {"message": "resource out of stock", "type": "out_of_stock",
                             "resource": server.get("commercial_type")}
            if not server.get("public_ips") or fault(state, "start_error"):
                return 400, {"message": "the instance cannot start: it has no public IP or private network",
                             "type": "precondition_failed"}
            server["state"] = "starting"
        if match.group(2) == "start":
            return 200, dict(server_view(server), volumes=list(server["volumes"].values()))
        return 202, {"task": {"id": "task", "status": "success"}}
    if re.fullmatch(r"/block/v1(?:alpha1)?/zones/[^/]+/volumes", path) and method == "GET":
        tags = query.get("tags", [])
        found = [volume_view(v) for v in volumes.values() if not tags or any(t in v["tags"] for t in tags)]
        found = found if first_page else []
        return 200, {"volumes": found, "total_count": len(found)}
    match = re.fullmatch(r"/block/v1(?:alpha1)?/zones/[^/]+/volumes/([^/]+)", path)
    if match:
        volume = volumes.get(match.group(1))
        if volume is None:
            return not_found("volume", match.group(1))
        if method == "GET":
            return 200, volume_view(volume)
        if method == "PATCH":
            volume["tags"] = json.loads(raw or "{}").get("tags", volume["tags"])
            return 200, volume_view(volume)
        if method == "DELETE":
            if volume["status"] == "in_use":
                return 412, {"message": "volume is in use", "type": "precondition_failed"}
            if fault(state, "volume_delete_error"):
                return 500, {"message": "internal error", "type": "internal_error"}
            del volumes[match.group(1)]
            return 204, {}
    if re.fullmatch(r"/instance/v1/zones/[^/]+/ips", path) and method == "GET":
        tags = [tag for tag in query.get("tags", [""])[0].split(",") if tag]
        found = [ip for ip in ips.values() if all(t in ip.get("tags", []) for t in tags)]
        found = found if first_page else []
        return 200, {"ips": found, "total_count": len(found)}
    if re.fullmatch(r"/instance/v1/zones/[^/]+/ips", path) and method == "POST":
        body = json.loads(raw or "{}")
        ip_id = str(uuid.uuid4())
        ips[ip_id] = {"id": ip_id, "address": "192.0.2.9", "type": body.get("type", "routed_ipv4"),
                      "tags": body.get("tags", []), "server": None, "state": "detached", "zone": "fr-par-2"}
        return 201, {"ip": ips[ip_id]}
    match = re.fullmatch(r"/instance/v1/zones/[^/]+/ips/([^/]+)", path)
    if match:
        if match.group(1) not in ips:
            return not_found("instance_ip", match.group(1))
        if method == "DELETE":
            del ips[match.group(1)]
            return 204, {}
        return 200, {"ip": ips[match.group(1)]}
    if path.startswith("/iam/"):
        return 404, {"message": "resource is not found", "type": "not_found"}
    state.setdefault("unknown", []).append(f"{method} {path}")
    return 501, {"message": f"fake: {method} {path} is not implemented", "type": "unknown"}


def serve(state_path, port_file):
    class Handler(BaseHTTPRequestHandler):
        def handle_any(self):
            length = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(length).decode() if length else ""
            url = urlparse(self.path)
            with LOCK:
                with open(state_path) as f:
                    state = json.load(f)
                code, payload = route(state, self.command, url.path, parse_qs(url.query), raw)
                with open(state_path, "w") as f:
                    json.dump(state, f)
            data = json.dumps(payload).encode()
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_GET = do_POST = do_DELETE = do_PATCH = do_PUT = handle_any

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    with open(port_file, "w") as f:
        f.write(str(server.server_address[1]))
    server.serve_forever()


def seed(state_path, specs):
    state = {"servers": {}, "volumes": {}, "ips": {}, "faults": {}}
    for spec in specs:
        kind, rest = spec.split(":", 1)
        if kind == "fault":
            name, count = rest.split("=")
            state["faults"][name] = int(count)
        elif kind == "orphan":
            volume_id, age, *tags = rest.split(",")
            state["volumes"][volume_id] = {
                "id": volume_id, "name": volume_id, "tags": tags,
                "status": "available", "created_at": stamp(age),
            }
        elif kind == "ip":
            ip_id, *tags = rest.split(",")
            state["ips"][ip_id] = {"id": ip_id, "address": "192.0.2.2", "server": None, "tags": tags}
        elif kind == "server":
            server_id, run, server_state, age = rest.split(",")
            volume_id, ip_id = f"vol-{server_id}", f"ip-{server_id}"
            tags = ["paneflow-cef-runner", run, f"{run}-{server_id}"]
            state["servers"][server_id] = {
                "id": server_id, "name": server_id, "state": server_state, "tags": tags,
                "creation_date": stamp(age),
                "volumes": {"0": {"id": volume_id, "volume_type": "sbs_volume", "zone": "fr-par-2"}},
                "public_ips": [{"id": ip_id, "address": "192.0.2.1", "dynamic": False, "state": "attached"}],
            }
            state["volumes"][volume_id] = {
                "id": volume_id, "name": f"{server_id}-root", "tags": tags, "status": "in_use",
                "references": [{"product_resource_id": server_id}], "created_at": stamp(age),
            }
            state["ips"][ip_id] = {"id": ip_id, "address": "192.0.2.1", "server": {"id": server_id}, "tags": tags}
        else:
            sys.exit(f"unknown spec {spec}")
    with open(state_path, "w") as f:
        json.dump(state, f)


def left(state_path, tag):
    with open(state_path) as f:
        state = json.load(f)
    servers = sorted(i for i, s in state["servers"].items() if tag in s["tags"])
    volumes = sorted(i for i, v in state["volumes"].items() if tag in v["tags"])
    ips = sorted(i for i, ip in state["ips"].items() if tag in ip.get("tags", []))
    print(" ".join(servers + volumes + ips) or "none")
    if state.get("unknown"):
        print("unknown calls: " + ", ".join(state["unknown"]), file=sys.stderr)


if __name__ == "__main__":
    command, state_file, *rest = sys.argv[1:]
    if command == "serve":
        serve(state_file, rest[0])
    elif command == "seed":
        seed(state_file, rest)
    elif command == "left":
        left(state_file, rest[0])
    else:
        sys.exit(__doc__)
