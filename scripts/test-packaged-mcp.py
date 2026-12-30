"""Check the packaged desktop host and stdio bridge on disposable CI runners."""

import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time


VERSION = json.loads((Path(__file__).resolve().parents[1] / "package.json").read_text())["version"]
APP_ID = "com.albertli.tamiox"
PROTOCOL = "2025-06-18"


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def exchange(executable):
    # Only query the protocol catalog. No tool invocation or approval is necessary.
    requests = [
        {"id": 1, "method": "initialize", "params": {
            "protocolVersion": PROTOCOL, "capabilities": {},
            "clientInfo": {"name": "TamioX package test", "version": VERSION},
        }},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/list"},
        {"id": 3, "method": "resources/list"},
        {"id": 4, "method": "ping"},
    ]
    batch = "".join(json.dumps({"jsonrpc": "2.0", **request}) + "\n" for request in requests)
    result = subprocess.run(
        [executable, "--mcp"], input=batch.encode(), stdout=subprocess.PIPE,
        check=True, timeout=35,
    )
    replies = [json.loads(line) for line in result.stdout.splitlines()]
    check([r["id"] for r in replies] == [1, 2, 3, 4], "Incomplete MCP response")
    check(all(r["jsonrpc"] == "2.0" and "result" in r for r in replies), "Invalid MCP response")
    init, tools, resources, pong = [r["result"] for r in replies]
    check(init["protocolVersion"] == PROTOCOL, "Unexpected protocol version")
    check(init["serverInfo"] == {"name": "tamiox", "version": VERSION}, "Wrong packaged version")
    names = {tool["name"] for tool in tools["tools"]}
    check(len(tools["tools"]) == len(names) == 24, "Unexpected MCP catalog")
    check({"list_hosts", "get_metrics", "run_command", "get_audit", "log_activity"} <= names, "Missing tool")
    check(any(r["uri"] == "tamio://hosts" for r in resources["resources"]), "Missing resource")
    check(pong == {}, "Invalid ping response")


def verify(label, executable, data_dir):
    print(f"Starting {label} in a clean CI account", flush=True)
    vault = data_dir / APP_ID / "vault.sqlite3"
    check(not vault.exists(), "Refusing to run against an existing vault")
    host = subprocess.Popen(
        [executable, "--mcp-host"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
    )
    try:
        # Wait for the host before starting a bridge so it cannot launch a second copy.
        until = time.monotonic() + 30
        while not vault.is_file():
            check(host.poll() is None, f"{label} exited at startup")
            check(time.monotonic() < until, f"{label} did not create a vault")
            time.sleep(0.1)
        exchange(executable)
        exchange(executable)
        check(host.poll() is None, f"{label} exited between clients")
        print(f"{label} passed two MCP sessions, 24 tools, hosts resource and ping")
    finally:
        if host.poll() is None:
            host.terminate()
            try:
                host.wait(timeout=10)
            except subprocess.TimeoutExpired:
                host.kill()
                host.wait()


def main():
    # Packages carry the production bundle ID. Never start them on a developer's machine.
    check(os.getenv("GITHUB_ACTIONS") == "true" and os.getenv("TAMIOX_RUNNER") == "github-hosted",
          "Run only on an ephemeral GitHub-hosted runner")
    root = Path(os.environ["RUNNER_TEMP"]) / "tamiox-package"
    if sys.platform == "darwin":
        verify("DMG", root / "TamioX.app/Contents/MacOS/tamiox",
               Path.home() / "Library/Application Support")
    elif sys.platform == "win32":
        (executable,) = root.rglob("tamiox.exe")
        verify("MSI", executable, Path(os.environ["APPDATA"]))
    elif sys.platform == "linux":
        # This D-Bus session has its own keyring service and no logged-in desktop.
        subprocess.run(
            ["gnome-keyring-daemon", "--unlock", "--components=secrets"],
            input=secrets.token_hex(32).encode(), stdout=subprocess.DEVNULL,
            timeout=15, check=True,
        )
        for label, path in [("DEB", "deb/usr/bin/tamiox"), ("AppImage", "image/AppRun")]:
            with tempfile.TemporaryDirectory() as data:
                os.environ["XDG_DATA_HOME"] = data
                verify(label, root / path, Path(data))
    else:
        raise RuntimeError("Unexpected runner")


if __name__ == "__main__":
    main()
