#!/usr/bin/env python3
"""Minimal mock NMOS device for testing nmos-viewer (stdlib only).

IS-04 Node API      on http://127.0.0.1:12345/x-nmos/node/v1.3/
IS-05 Connection API on http://127.0.0.1:12346/x-nmos/connection/v1.1/
IS-08 Channel Mapping on http://127.0.0.1:12346/x-nmos/channelmapping/v1.0/
IS-04 Query API     on http://127.0.0.1:12347/x-nmos/query/v1.3/  (paged)

The IS-05/IS-08 APIs live on a second port and are only advertised via the
device's `controls`, to exercise the viewer's endpoint discovery.
"""

import copy
import json
import os
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HOST = "127.0.0.1"
NODE_PORT = 12345
CTRL_PORT = 12346
QUERY_PORT = 12347
CTRL = f"http://{HOST}:{CTRL_PORT}/x-nmos"


def ver():
    t = time.time()
    return f"{int(t)}:{int((t % 1) * 1e9)}"


NODE_ID = "1b4c3e8a-0000-4000-8000-000000000001"
DEV_ID = "1b4c3e8a-0000-4000-8000-000000000002"
SRC_ID = "1b4c3e8a-0000-4000-8000-000000000003"
FLOW_ID = "1b4c3e8a-0000-4000-8000-000000000004"
TX_ID = "1b4c3e8a-0000-4000-8000-000000000005"
RX_ID = "1b4c3e8a-0000-4000-8000-000000000006"

SDP = f"""v=0
o=- 1 1 IN IP4 192.168.1.10
s=Mock Audio Sender
t=0 0
m=audio 5004 RTP/AVP 97
c=IN IP4 239.1.1.1/32
a=source-filter: incl IN IP4 239.1.1.1 192.168.1.10
a=rtpmap:97 L24/48000/2
a=ptime:1
a=ts-refclk:ptp=IEEE1588-2008:00-00-00-00-00-00-00-00:0
a=mediaclk:direct=0
"""

node = {
    "id": NODE_ID, "version": ver(), "label": "Mock Node", "description": "nmos-viewer mock",
    "tags": {}, "href": f"http://{HOST}:{NODE_PORT}/", "hostname": "mock-node",
    "api": {"versions": ["v1.3"], "endpoints": [{"host": HOST, "port": NODE_PORT, "protocol": "http"}]},
    "caps": {}, "services": [], "clocks": [{"name": "clk0", "ref_type": "internal"}],
    "interfaces": [{"chassis_id": None, "port_id": "00-11-22-33-44-55", "name": "eth0"}],
}
device = {
    "id": DEV_ID, "version": ver(), "label": "Mock Audio Device", "description": "", "tags": {},
    "type": "urn:x-nmos:device:generic", "node_id": NODE_ID,
    "senders": [TX_ID], "receivers": [RX_ID],
    "controls": [
        {"type": "urn:x-nmos:control:sr-ctrl/v1.1", "href": f"{CTRL}/connection/v1.1/", "authorization": False},
        {"type": "urn:x-nmos:control:cm-ctrl/v1.0", "href": f"{CTRL}/channelmapping/v1.0/", "authorization": False},
    ],
}
source = {
    "id": SRC_ID, "version": ver(), "label": "Mic Source", "description": "", "tags": {},
    "format": "urn:x-nmos:format:audio", "caps": {}, "device_id": DEV_ID, "parents": [],
    "clock_name": "clk0", "grain_rate": {"numerator": 48000},
    "channels": [{"label": "L"}, {"label": "R"}],
}
flow = {
    "id": FLOW_ID, "version": ver(), "label": "Mic Flow", "description": "", "tags": {},
    "format": "urn:x-nmos:format:audio", "source_id": SRC_ID, "device_id": DEV_ID, "parents": [],
    "media_type": "audio/L24", "sample_rate": {"numerator": 48000}, "bit_depth": 24,
}
sender = {
    "id": TX_ID, "version": ver(), "label": "Mic Sender", "description": "", "tags": {},
    "flow_id": FLOW_ID, "transport": "urn:x-nmos:transport:rtp.mcast", "device_id": DEV_ID,
    "manifest_href": f"{CTRL}/connection/v1.1/single/senders/{TX_ID}/transportfile/",
    "interface_bindings": ["eth0"], "subscription": {"receiver_id": None, "active": True},
}
receiver = {
    "id": RX_ID, "version": ver(), "label": "Speaker Receiver", "description": "", "tags": {},
    "format": "urn:x-nmos:format:audio", "caps": {"media_types": ["audio/L24"]},
    "device_id": DEV_ID, "transport": "urn:x-nmos:transport:rtp",
    "interface_bindings": ["eth0"], "subscription": {"sender_id": None, "active": False},
}
IS04 = {"self": node, "devices": [device], "sources": [source], "flows": [flow],
        "senders": [sender], "receivers": [receiver]}

ACT_NONE = {"mode": None, "requested_time": None, "activation_time": None}
is05 = {
    "senders": {TX_ID: {
        "staged": {"receiver_id": None, "master_enable": True, "activation": dict(ACT_NONE),
                   "transport_params": [{"source_ip": "192.168.1.10", "destination_ip": "239.1.1.1",
                                         "source_port": 5004, "destination_port": 5004,
                                         "rtp_enabled": True}]},
        "constraints": [{"destination_port": {"minimum": 1024, "maximum": 65535},
                         "source_ip": {"enum": ["192.168.1.10"]}, "destination_ip": {},
                         "source_port": {}, "rtp_enabled": {}}],
    }},
    "receivers": {RX_ID: {
        "staged": {"sender_id": None, "master_enable": False, "activation": dict(ACT_NONE),
                   "transport_file": {"data": None, "type": None},
                   "transport_params": [{"source_ip": None, "multicast_ip": None, "interface_ip": "192.168.1.20",
                                         "destination_port": 5004, "rtp_enabled": True}]},
        "constraints": [{"interface_ip": {"enum": ["192.168.1.20"]}, "destination_port": {},
                         "source_ip": {}, "multicast_ip": {}, "rtp_enabled": {}}],
    }},
}
# MOCK_SCALE=<n> adds n extra senders and n extra receivers (IS-04 + IS-05),
# e.g. MOCK_SCALE=20000 to test huge devices / registries.
SCALE = int(os.environ.get("MOCK_SCALE", "0"))
for k in range(SCALE):
    tid = f"5e7d0000-0000-4000-8000-{k:012d}"
    rid = f"7ec00000-0000-4000-8000-{k:012d}"
    IS04["senders"].append(dict(copy.deepcopy(sender), id=tid, label=f"Sender {k + 1}",
                                manifest_href=f"{CTRL}/connection/v1.1/single/senders/{tid}/transportfile/"))
    IS04["receivers"].append(dict(copy.deepcopy(receiver), id=rid, label=f"Receiver {k + 1}"))
    device["senders"].append(tid)
    device["receivers"].append(rid)
    is05["senders"][tid] = copy.deepcopy(is05["senders"][TX_ID])
    is05["receivers"][rid] = copy.deepcopy(is05["receivers"][RX_ID])
# Look up IS-04 resources by id (the PATCH handler updates their subscription).
IS04_BY_ID = {o["id"]: o for coll in IS04.values() if isinstance(coll, list) for o in coll}

for kind in is05.values():
    for e in kind.values():
        e["active"] = copy.deepcopy(e["staged"])

is08_io = {
    "inputs": {
        "in1": {"properties": {"name": "Mic In", "description": "4ch mic preamp"},
                "parent": {"type": "source", "id": SRC_ID},
                "channels": [{"label": "1"}, {"label": "2"}, {"label": "3"}, {"label": "4"}],
                "caps": {"reordering": True, "block_size": 1}},
        "in2": {"properties": {"name": "Line In", "description": ""}, "parent": {"type": None, "id": None},
                "channels": [{"label": "L"}, {"label": "R"}], "caps": {"reordering": True, "block_size": 1}},
    },
    "outputs": {
        "out1": {"properties": {"name": "Main Out", "description": ""}, "source_id": SRC_ID,
                 "channels": [{"label": "L"}, {"label": "R"}], "caps": {"routable_inputs": None}},
        "out2": {"properties": {"name": "Aux Out", "description": "mic only"}, "source_id": None,
                 "channels": [{"label": "A"}, {"label": "B"}, {"label": "C"}, {"label": "D"}],
                 "caps": {"routable_inputs": ["in1", None]}},
    },
}
is08_map = {
    "out1": {"0": {"input": "in2", "channel_index": 0}, "1": {"input": "in2", "channel_index": 1}},
    "out2": {str(i): {"input": None, "channel_index": None} for i in range(4)},
}

# MOCK_IS08="<inputs>x<channels>,<outputs>x<channels>" adds a large extra
# block of IS-08 I/O, e.g. MOCK_IS08=16x8,16x8 for a 128 x 128 matrix.
if os.environ.get("MOCK_IS08"):
    (ni, ci), (no, co) = (map(int, part.split("x")) for part in os.environ["MOCK_IS08"].split(","))
    for i in range(ni):
        is08_io["inputs"][f"bin{i + 1}"] = {
            "properties": {"name": f"Big In {i + 1}", "description": ""}, "parent": {"type": None, "id": None},
            "channels": [{"label": f"{c + 1}"} for c in range(ci)], "caps": {"reordering": True, "block_size": 1}}
    for o in range(no):
        oid = f"bout{o + 1}"
        is08_io["outputs"][oid] = {
            "properties": {"name": f"Big Out {o + 1}", "description": ""}, "source_id": None,
            "channels": [{"label": f"{c + 1}"} for c in range(co)], "caps": {"routable_inputs": None}}
        is08_map[oid] = {str(c): {"input": f"bin{(o % ni) + 1}", "channel_index": c % ci} for c in range(co)}

lock = threading.Lock()


def deep_merge(dst, src):
    for k, v in src.items():
        if isinstance(v, dict) and isinstance(dst.get(k), dict):
            deep_merge(dst[k], v)
        elif k == "transport_params" and isinstance(v, list) and isinstance(dst.get(k), list):
            for d, s in zip(dst[k], v):
                d.update(s)
        else:
            dst[k] = v


def tai_now():
    t = time.time() + 37
    return f"{int(t)}:{int((t % 1) * 1e9)}"


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        print(f"[{self.server.server_port}] {fmt % args}")

    def send_json(self, code, body, headers=()):
        data = json.dumps(body, indent=None if SCALE else 2).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Access-Control-Allow-Origin", "*")
        for k, v in headers:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)

    def send_text(self, code, text, ctype):
        data = text.encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def error(self, code, msg):
        self.send_json(code, {"code": code, "error": msg, "debug": self.path})

    def segs(self):
        return [s for s in self.path.split("?")[0].split("/") if s]

    def body(self):
        n = int(self.headers.get("Content-Length") or 0)
        return json.loads(self.rfile.read(n) or b"null")

    # ---------------------------------------------------------------- GET
    def do_GET(self):
        with lock:
            s = self.segs()
            port = self.server.server_port
            if s == ["x-nmos"]:
                listing = {NODE_PORT: ["node/"], QUERY_PORT: ["query/"]}.get(port, ["connection/", "channelmapping/"])
                return self.send_json(200, listing)
            if port == NODE_PORT:
                return self.node_get(s[1:])
            if port == QUERY_PORT:
                return self.query_get(s[1:])
            return self.ctrl_get(s[1:])

    def query_get(self, s):
        """IS-04 Query API with paging (paging.since / until / limit)."""
        if s == ["query"]:
            return self.send_json(200, ["v1.3/"])
        if s[:2] != ["query", "v1.3"]:
            return self.error(404, "not found")
        colls = {"nodes": [node], **{k: v for k, v in IS04.items() if k != "self"}, "subscriptions": []}
        r = s[2:]
        if not r:
            return self.send_json(200, [k + "/" for k in colls])
        if r[0] not in colls:
            return self.error(404, "not found")
        items = colls[r[0]]
        if len(r) == 2:
            for o in items:
                if o["id"] == r[1]:
                    return self.send_json(200, o)
            return self.error(404, "resource not found")
        # Resource k has the (fake) update timestamp "k+1:0".
        from urllib.parse import parse_qs, urlsplit
        q = {k: v[0] for k, v in parse_qs(urlsplit(self.path).query).items()}
        limit = min(int(q.get("paging.limit", 10)), 100)
        ts = lambda v: int(v.split(":")[0])
        if "paging.since" in q:
            since = ts(q["paging.since"])
            page = items[since:since + limit]
            until = since + len(page)
        else:
            until = min(ts(q["paging.until"]), len(items)) if "paging.until" in q else len(items)
            since = max(0, until - limit)
            page = items[since:until]
        base = f"http://{HOST}:{QUERY_PORT}/x-nmos/query/v1.3/{r[0]}/"
        link = (f'<{base}?paging.since={until}:0&paging.limit={limit}>; rel="next", '
                f'<{base}?paging.until={since}:0&paging.limit={limit}>; rel="prev"')
        return self.send_json(200, page, [("X-Paging-Limit", str(limit)), ("X-Paging-Since", f"{since}:0"),
                                          ("X-Paging-Until", f"{until}:0"), ("Link", link)])

    def node_get(self, s):
        if s == ["node"]:
            return self.send_json(200, ["v1.3/"])
        if s[:2] != ["node", "v1.3"]:
            return self.error(404, "not found")
        r = s[2:]
        if not r:
            return self.send_json(200, [k + "/" for k in IS04])
        if r == ["self"]:
            return self.send_json(200, node)
        if len(r) == 1 and r[0] in IS04:
            return self.send_json(200, IS04[r[0]])
        if len(r) == 2 and r[0] in IS04:
            for o in IS04[r[0]]:
                if o["id"] == r[1]:
                    return self.send_json(200, o)
        return self.error(404, "resource not found")

    def ctrl_get(self, s):
        if s == ["connection"]:
            return self.send_json(200, ["v1.1/"])
        if s == ["channelmapping"]:
            return self.send_json(200, ["v1.0/"])
        if s[:2] == ["connection", "v1.1"]:
            return self.is05_get(s[2:])
        if s[:2] == ["channelmapping", "v1.0"]:
            return self.is08_get(s[2:])
        return self.error(404, "not found")

    def is05_get(self, r):
        if not r:
            return self.send_json(200, ["bulk/", "single/"])
        if r == ["single"]:
            return self.send_json(200, ["senders/", "receivers/"])
        if r == ["bulk"]:
            return self.send_json(200, ["senders/", "receivers/"])
        if len(r) >= 2 and r[0] == "single" and r[1] in is05:
            kind = r[1]
            if len(r) == 2:
                return self.send_json(200, [i + "/" for i in is05[kind]])
            e = is05[kind].get(r[2])
            if e is None:
                return self.error(404, "no such " + kind[:-1])
            if len(r) == 3:
                parts = ["constraints/", "staged/", "active/", "transporttype/"]
                if kind == "senders":
                    parts.append("transportfile/")
                return self.send_json(200, parts)
            part = r[3]
            if part in ("staged", "active", "constraints"):
                return self.send_json(200, e[part])
            if part == "transporttype":
                return self.send_json(200, "urn:x-nmos:transport:rtp")
            if part == "transportfile" and kind == "senders":
                if not e["active"]["master_enable"]:
                    return self.error(404, "sender not active")
                return self.send_text(200, SDP, "application/sdp")
        return self.error(404, "not found")

    def is08_get(self, r):
        if not r:
            return self.send_json(200, ["inputs/", "outputs/", "map/", "io/"])
        if r == ["io"]:
            return self.send_json(200, is08_io)
        if r == ["map"]:
            return self.send_json(200, ["activations/", "active/"])
        if r == ["map", "active"]:
            return self.send_json(200, {"activation": {"mode": None, "requested_time": None,
                                                       "activation_time": tai_now()}, "map": is08_map})
        if r == ["map", "activations"]:
            return self.send_json(200, {})
        for kind in ("inputs", "outputs"):
            if r and r[0] == kind:
                if len(r) == 1:
                    return self.send_json(200, [k + "/" for k in is08_io[kind]])
                item = is08_io[kind].get(r[1])
                if item is None:
                    return self.error(404, "no such " + kind[:-1])
                subs = ["properties/", "channels/", "caps/"]
                subs += ["parent/"] if kind == "inputs" else ["sourceid/"]
                if len(r) == 2:
                    return self.send_json(200, subs)
                key = {"sourceid": "source_id"}.get(r[2], r[2])
                if key in item:
                    return self.send_json(200, item[key])
        return self.error(404, "not found")

    # -------------------------------------------------------------- PATCH
    def do_PATCH(self):
        with lock:
            r = self.segs()[1:]
            if not (self.server.server_port == CTRL_PORT and r[:3] == ["connection", "v1.1", "single"]
                    and len(r) == 6 and r[5] == "staged" and r[3] in is05):
                return self.error(405, "method not allowed")
            kind, rid = r[3], r[4]
            e = is05[kind].get(rid)
            if e is None:
                return self.error(404, "not found")
            try:
                patch = self.body()
            except json.JSONDecodeError as ex:
                return self.error(400, f"invalid JSON: {ex}")
            if not isinstance(patch, dict):
                return self.error(400, "body must be an object")
            port = patch.get("transport_params", [{}])[0].get("destination_port") if isinstance(
                patch.get("transport_params"), list) and patch["transport_params"] else None
            if port is not None and not (isinstance(port, int) and 1024 <= port <= 65535) and port != "auto":
                return self.error(400, "destination_port violates constraints")
            act = patch.pop("activation", None)
            deep_merge(e["staged"], patch)
            if act and act.get("mode") == "activate_immediate":
                e["staged"]["activation"] = dict(ACT_NONE)
                e["active"] = copy.deepcopy(e["staged"])
                e["active"]["activation"] = {"mode": "activate_immediate", "requested_time": None,
                                             "activation_time": tai_now()}
                res = IS04_BY_ID[rid]
                res["subscription"]["active"] = bool(e["active"]["master_enable"])
                if kind == "receivers":
                    res["subscription"]["sender_id"] = e["active"]["sender_id"]
                res["version"] = ver()
                resp = copy.deepcopy(e["staged"])
                resp["activation"] = e["active"]["activation"]
                return self.send_json(200, resp)
            if act:
                e["staged"]["activation"] = dict(act, activation_time=None)
                return self.send_json(202, e["staged"])
            return self.send_json(200, e["staged"])

    # --------------------------------------------------------------- POST
    def do_POST(self):
        with lock:
            r = self.segs()[1:]
            if not (self.server.server_port == CTRL_PORT and r == ["channelmapping", "v1.0", "map", "activations"]):
                return self.error(405, "method not allowed")
            try:
                body = self.body()
            except json.JSONDecodeError as ex:
                return self.error(400, f"invalid JSON: {ex}")
            action = body.get("action", {})
            for out, chans in action.items():
                o = is08_io["outputs"].get(out)
                if o is None:
                    return self.error(400, f"unknown output {out}")
                for ch, route in chans.items():
                    inp = route.get("input")
                    routable = o["caps"]["routable_inputs"]
                    if routable is not None and inp not in routable:
                        return self.error(400, f"input {inp} not routable to {out}")
                    if inp is not None:
                        if inp not in is08_io["inputs"]:
                            return self.error(400, f"unknown input {inp}")
                        if route.get("channel_index", 99) >= len(is08_io["inputs"][inp]["channels"]):
                            return self.error(400, "channel_index out of range")
            for out, chans in action.items():
                is08_map[out].update(chans)
            return self.send_json(200, {"0": {"activation": {"mode": "activate_immediate",
                                                             "requested_time": None,
                                                             "activation_time": tai_now()},
                                              "action": action}})


class Server(ThreadingHTTPServer):
    request_queue_size = 128
    daemon_threads = True


def main():
    servers = [Server((HOST, p), Handler) for p in (NODE_PORT, CTRL_PORT, QUERY_PORT)]
    for s in servers[1:]:
        threading.Thread(target=s.serve_forever, daemon=True).start()
    print(f"Mock NMOS node: http://{HOST}:{NODE_PORT}/x-nmos/  (controls on :{CTRL_PORT}, "
          f"query API on :{QUERY_PORT}, {1 + SCALE} senders / receivers)")
    servers[0].serve_forever()


if __name__ == "__main__":
    main()
