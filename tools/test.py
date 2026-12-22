"""Checks a running tool server: python test.py (uses test agents g91 and g92)."""
import base64
import json
import os
import pathlib
import sys

import test_client
from test_client import call, check, post

check("no token refused", post("tools/list", token=None)[0] == 401)
check("wrong token refused", post("tools/list", token="x" * 64)[0] == 401)
check("browser origin refused", post("tools/list", extra={"Origin": "https://evil.example"})[0] == 403)
check("foreign host refused", post("tools/list", extra={"Host": "evil.example"})[0] == 403)

status, reply = post("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                    "clientInfo": {"name": "test", "version": "1"}})
check("initialize", status == 200 and "tools" in reply["result"]["capabilities"], reply)
names = sorted(t["name"] for t in post("tools/list")[1]["result"]["tools"])
check("eleven tools", names == sorted([
    "delegate", "job_result",
    "create_project", "read_file", "run_shell", "write_file", "project_brief",
    "update_state", "log_decision", "post_handoff", "ack_handoff"]), names)

error, text = call("run_shell", agent="g91", command="whoami; pwd; echo 'quo\"ted $HOME'")
check("run_shell", not error and "agent\n/work\nquo\"ted $HOME" in text, text)
error, text = call("create_project", agent="g91", name="demo")
check("create_project", not error and "created /work/demo" in text, text)
odd = "demo/a b'\"$(id);x.txt"
content = "line 1\n\"quotes\" $(id) `id` \u00e9\n"
error, text = call("write_file", agent="g91", path=odd, content=content)
check("write_file with a hostile name", not error, text)
error, text = call("read_file", agent="g91", path=odd)
check("read_file returns it unchanged", not error and content in text, text)

error, text = call("read_file", agent="g92", path=odd)
check("other agent cannot read it", error, text)
error, text = call("run_shell", agent="g92", command="cat /srv/agents/g91/demo/* ../g91/demo/* /mnt/c/Windows/win.ini")
check("no escape from the sandbox", error and "quotes" not in text, text)
error, text = call("write_file", agent="g91", path="../../usr/evil", content="x")
check("cannot write outside", error, text)
for bad in ["g1; id", "../g1", "root", "g0", "G1", ""]:
    error, text = call("run_shell", agent=bad, command="id")
    check(f"agent {bad!r} refused", error and "uid=" not in text, text)
error, text = call("create_project", agent="g91", name="../x")
check("bad project name refused", error and "name may use" in text, text)
error, text = call("run_shell", agent="g91", command="sleep 30", timeout_seconds=2)
check("timeout stops the command", error and "timed out" in text, text)
error, text = call("run_shell", agent="g91", command="head -c 1000000 /dev/zero | tr '\\0' a")
check("output is capped", len(text) < 101_000 and "[output cut]" in text, len(text))

project = f"test-{__import__('time').time_ns()}"
args = {"project_id": project, "agent": "g91"}
error, text = call("update_state", expected_version=0, section="goal", content="ship", **args)
check("update_state", not error and "version 1" in text, text)
error, text = call("update_state", expected_version=0, section="goal", content="clobber", **args)
check("stale write refused", error and "stale" in text, text)
error, text = call("log_decision", summary="use debian", rationale="compat", **args)
check("log_decision", not error and "version 2" in text, text)
error, text = call("post_handoff", to="g92", message="write tests", **args)
check("post_handoff", not error, text)
error, text = call("project_brief", project_id=project, agent="g92", since_version=1)
check("brief shows the news", not error and "write tests" in text and "use debian" in text and "ship" in text, text)
error, text = call("ack_handoff", project_id=project, agent="g92", handoff_id=1)
check("ack_handoff", not error, text)
error, text = call("project_brief", project_id=project, agent="g92")
check("done handoff is gone", "write tests" not in text, text)
error, text = call("project_brief", project_id="../../x", agent="g92")
check("bad project id refused", error and "project_id may" in text, text)
(pathlib.Path(os.environ.get("HUB_DATA") or pathlib.Path(__file__).parent.parent / "data") / "projects" / f"{project}.json").unlink()

program = base64.b64encode(pathlib.Path("C:/Windows/System32/whoami.exe").read_bytes()).decode()
error, text = call("run_shell", agent="g91", timeout_seconds=30,
                   command=f"echo {program} | base64 -d > w.exe && chmod +x w.exe && ./w.exe")
check("cannot run a Windows program", error and "\\" not in text.split("--- stdout")[1].split("--- stderr")[0], text)

call("run_shell", agent="g91", command="rm -rf /work/* /work/.[!.]*")
sys.exit(1 if test_client.failed else 0)
