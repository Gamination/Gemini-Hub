"""Checks the public side locally. Start the server with
HUB_PUBLIC_URL=http://127.0.0.1:8083, then: python test_oauth.py"""
import base64
import hashlib
import json
import os
import pathlib
import secrets
import sys
import urllib.error
import urllib.parse
import urllib.request

BASE = os.environ.get("BASE", "http://127.0.0.1:8083")
HERE = pathlib.Path(os.environ.get("HUB_BIN") or pathlib.Path(__file__).parent / "target/release")
SECRETS = json.loads((HERE / "oauth-secrets.json").read_text())
STATIC = (HERE / "tools-token.txt").read_text().strip()
REDIRECT = "https://oauth-redirect.googleusercontent.com/r/test"
failed = 0


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


opener = urllib.request.build_opener(NoRedirect)


def http(path, form=None, body=None, headers=None):
    data = urllib.parse.urlencode(form).encode() if form else body
    try:
        with opener.open(urllib.request.Request(BASE + path, data, headers or {}), timeout=30) as r:
            return r.status, r.headers, r.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, e.headers, e.read().decode()


def check(name, ok, detail=""):
    global failed
    failed += not ok
    print("PASS" if ok else "FAIL", name, "" if ok else repr(detail)[:300])


def mcp(token, method="tools/list", params=None, **extra):
    headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream", **extra}
    if token:
        headers["Authorization"] = "Bearer " + token
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}).encode()
    return http("/mcp", body=body, headers=headers)


def pkce():
    verifier = secrets.token_urlsafe(32)
    digest = hashlib.sha256(verifier.encode()).digest()
    return verifier, base64.urlsafe_b64encode(digest).decode().rstrip("=")


def ask(challenge, **change):
    return {"response_type": "code", "client_id": SECRETS["client_id"], "redirect_uri": REDIRECT,
            "state": 'a b&"<x>', "code_challenge": challenge, "code_challenge_method": "S256", **change}


def authorize(challenge, password=SECRETS["password"], **change):
    return http("/authorize", form={**ask(challenge, **change), "password": password})


def new_code(challenge):
    location = authorize(challenge)[1]["Location"]
    return urllib.parse.parse_qs(urllib.parse.urlparse(location).query)


def token(secret=SECRETS["client_secret"], **form):
    status, _, text = http("/token", form={"client_id": SECRETS["client_id"], "client_secret": secret, **form})
    return status, json.loads(text) if text.startswith("{") else {}


def exchange(code, verifier, **change):
    return token(**{"grant_type": "authorization_code", "code": code, "code_verifier": verifier,
                    "redirect_uri": REDIRECT, **change})


status, headers, _ = mcp(None)
check("no token: 401 pointing at metadata", status == 401 and "resource_metadata" in headers["WWW-Authenticate"], status)
check("local static token refused here", mcp(STATIC)[0] == 401)
meta = json.loads(http("/.well-known/oauth-authorization-server")[2])
check("server metadata", meta["token_endpoint"] == BASE + "/token" and meta["code_challenge_methods_supported"] == ["S256"], meta)
resource = json.loads(http("/.well-known/oauth-protected-resource/mcp")[2])
check("resource metadata", resource["resource"] == BASE + "/mcp", resource)

verifier, challenge = pkce()
page = http("/authorize?" + urllib.parse.urlencode(ask(challenge)))
check("consent page", page[0] == 200 and "Allow" in page[2] and "&quot;&lt;x&gt;" in page[2], page[0])
for name, change in [("foreign redirect", {"redirect_uri": "https://evil.example/r/x"}),
                     ("unknown client", {"client_id": "nope"}),
                     ("no PKCE", {"code_challenge": ""}),
                     ("plain PKCE", {"code_challenge_method": "plain"})]:
    status, headers, _ = authorize(challenge, **change)
    check(f"{name} refused, not redirected", status == 400 and "Location" not in headers, status)
status, headers, _ = authorize(challenge, password="guess")
check("wrong password gives no code", status == 403 and "Location" not in headers, status)

answer = new_code(challenge)
check("state comes back unchanged", answer["state"] == ['a b&"<x>'], answer)
code = answer["code"][0]
check("wrong client secret", token("bad", grant_type="authorization_code", code=code)[0] == 401)
status, issued = exchange(code, verifier)
check("code exchanged", status == 200 and issued.get("access_token"), issued)
check("code works only once", exchange(code, verifier)[0] == 400)
check("wrong verifier", exchange(new_code(challenge)["code"][0], "x" * 43)[0] == 400)
check("other redirect at exchange", exchange(new_code(challenge)["code"][0], verifier, redirect_uri=REDIRECT + "2")[0] == 400)

status, _, text = mcp(issued["access_token"])
check("access token reaches the tools", status == 200 and "project_brief" in text, status)
name = json.loads(mcp(issued["access_token"], "initialize", {"protocolVersion": "2025-06-18",
    "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}})[2])["result"]["serverInfo"]["name"]
check("server has its own name", name == "Gemini Hub", name)
check("run_shell is not listed publicly", "run_shell" not in text, text)
status, _, text = mcp(issued["access_token"], "tools/call",
                      {"name": "run_shell", "arguments": {"agent": "g91", "command": "echo ran-it"}})
check("run_shell cannot be called publicly", "ran-it" not in text and "error" in text, text)
check("foreign host refused", mcp(issued["access_token"], Host="evil.example")[0] == 403)
check("browser origin refused", mcp(issued["access_token"], Origin="https://evil.example")[0] == 403)
check("refresh token is not an access token", mcp(issued["refresh_token"])[0] == 401)
status, again = token(grant_type="refresh_token", refresh_token=issued["refresh_token"])
check("refresh", status == 200 and again["refresh_token"] == issued["refresh_token"] and mcp(again["access_token"])[0] == 200, status)
check("made-up refresh token", token(grant_type="refresh_token", refresh_token="zzz")[0] == 400)
basic = base64.b64encode(f"{SECRETS['client_id']}:{SECRETS['client_secret']}".encode()).decode()
reply = http("/token", form={"grant_type": "refresh_token", "refresh_token": issued["refresh_token"]},
             headers={"Authorization": "Basic " + basic})
check("client may use Basic auth", reply[0] == 200, reply[0])
sys.exit(1 if failed else 0)
