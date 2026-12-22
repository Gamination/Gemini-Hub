"""Helpers for talking to the local tool server."""
import json
import os
import pathlib
import urllib.error
import urllib.request

URL = os.environ.get("URL", "http://127.0.0.1:8082/mcp")
TOKEN = (pathlib.Path(os.environ.get("HUB_BIN") or pathlib.Path(__file__).parent / "target/release") / "tools-token.txt").read_text().strip()
failed = 0


def post(method, params=None, token=TOKEN, extra=None):
    body = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}
    headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
    if token:
        headers["Authorization"] = "Bearer " + token
    headers.update(extra or {})
    request = urllib.request.Request(URL, json.dumps(body).encode(), headers)
    try:
        with urllib.request.urlopen(request, timeout=200) as reply:
            return reply.status, json.loads(reply.read())
    except urllib.error.HTTPError as error:
        return error.code, {}


def call(tool, **arguments):
    result = post("tools/call", {"name": tool, "arguments": arguments})[1]["result"]
    return bool(result.get("isError")), result["content"][0]["text"]


def check(name, ok, detail=""):
    global failed
    failed += not ok
    print("PASS" if ok else "FAIL", name, "" if ok else repr(detail)[:400])
