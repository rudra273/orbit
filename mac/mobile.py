"""Run a source checkout of Orbit on a private Tailscale HTTPS endpoint."""
import contextlib
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[1]
CONFIG = Path.home() / ".config/orbit"
PORT = 8787
LOCAL = f"http://127.0.0.1:{PORT}"
INSTALL = "Install Tailscale on the Mac and phone from https://tailscale.com/download and sign in to the same tailnet."


def tailscale():
    cli = shutil.which("tailscale")
    app = Path("/Applications/Tailscale.app/Contents/MacOS/Tailscale")
    # The macOS shell wrapper forks the app CLI. Manage its foreground
    # process directly so stopping mobile releases the Serve handler.
    if cli and app.is_file():
        with open(cli, "rb") as f:
            wrapper = f.read(512).strip()
        if wrapper == f'#!/bin/sh\n{app} "$@"'.encode():
            return str(app)
    if not cli:
        if not app.is_file():
            raise ValueError(INSTALL)
        cli = str(app)
    return cli


def read_status(cli, *args):
    result = subprocess.run([cli, *args, "--json"], capture_output=True, text=True)
    if result.returncode:
        raise ValueError(f"Could not read Tailscale status. Open Tailscale and connect. {result.stderr.strip()}")
    return json.loads(result.stdout) or {}


def mobile_origin(cli):
    status = read_status(cli, "status")
    if status.get("BackendState") != "Running":
        raise ValueError(INSTALL)
    host = status.get("Self", {}).get("DNSName", "").rstrip(".")
    if not re.fullmatch(r"(?:[a-zA-Z0-9-]+\.)+ts\.net", host):
        raise ValueError("Enable MagicDNS for this tailnet and reconnect the Mac.")
    return f"https://{host}:{PORT}"


def check_serve_port(status):
    # Check configured background and foreground handlers before allocating our port.
    configs = [status, *(status.get("Foreground") or {}).values()]
    for config in configs:
        if (str(PORT) in (config.get("TCP") or {})
                or any(k.endswith(f":{PORT}") for k in (config.get("Web") or {}))
                or any(k.endswith(f":{PORT}") and v for k, v in (config.get("AllowFunnel") or {}).items())):
            raise ValueError(f"Tailscale port {PORT} already has a handler. Inspect 'tailscale serve status' before starting Orbit.")


def init_env():
    if Path(".env").exists():
        return
    text = Path(".env.example").read_text().replace("ORBIT_TENANT_ID=\n", f"ORBIT_TENANT_ID={uuid.uuid4()}\n")
    text = text.replace("ORBIT_TOKEN=\n", f"ORBIT_TOKEN={secrets.token_hex(32)}\n")
    # Publish a complete, owner-only file, including when two launches race.
    with tempfile.NamedTemporaryFile(mode="w", dir=".", prefix=".orbit-setup-") as tmp:
        tmp.write(text)
        tmp.flush()
        try:
            os.link(tmp.name, ".env")
        except FileExistsError:
            pass


def settings():
    # Use the same shell-file semantics as make run. Keep credentials out of argv and stdout on the terminal.
    cmd = 'set -a; . ./.env || exit 1; exec "$@"'
    read = 'import json,os; print(json.dumps(dict(os.environ)))'
    return json.loads(subprocess.check_output(["/bin/sh", "-c", cmd, "orbit", sys.executable, "-c", read]))


def pair(origin, key):
    conn = http.client.HTTPConnection("127.0.0.1", PORT, timeout=3)
    try:
        conn.request("GET", "/.well-known/oauth-authorization-server")
        response = conn.getresponse()
        if response.status != 200 or json.loads(response.read()).get("issuer") != LOCAL:
            raise ValueError("Start 'make mobile' before requesting a phone code.")
        # Check the phone origin separately. Never send the owner key there.
        remote = http.client.HTTPSConnection(origin.split("://", 1)[1], timeout=5)
        try:
            remote.request("GET", "/.well-known/oauth-authorization-server")
            metadata = remote.getresponse()
            if metadata.status != 200 or json.loads(metadata.read()).get("issuer") != origin:
                raise ValueError("Orbit mobile HTTPS is unavailable.")
        finally:
            remote.close()
        conn.request("POST", "/v1/ui/pair", body=b"", headers={"Authorization": "Bearer " + key})
        response = conn.getresponse()
        if response.status != 200:
            raise ValueError(f"Pairing failed (HTTP {response.status}). Check the Orbit owner key in .env.")
        code = response.read().decode()
    finally:
        conn.close()
    if not re.fullmatch("[a-f0-9]{12}", code):
        raise ValueError("Invalid pairing response from Orbit.")
    url = origin + "/ui/mac/pair"
    if shutil.which("qrencode"):
        subprocess.run(["qrencode", "-t", "ANSIUTF8", url], check=False)
    print(f"On your phone, connect Tailscale and open {url}\nFull Orbit owner access · single-use code (5 minutes): {code[:4]}-{code[4:8]}-{code[8:]}\nSave {origin}/ui to your home screen.", flush=True)


@contextlib.contextmanager
def child(argv, **kwargs):
    process = subprocess.Popen(argv, **kwargs)
    try:
        yield process
    finally:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def wait_for(processes, probe, label, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for p in processes:
            if p.poll() is not None:
                raise ValueError(f"{p.args[0]} exited during {label}.")
        if probe():
            return
        time.sleep(0.5)
    raise ValueError(f"Timed out waiting for {label}.")


def healthy(url):
    result = subprocess.run(["curl", "--noproxy", "*", "-fsS", "--max-time", "3", url + "/healthz"],
                            capture_output=True)
    return result.returncode == 0 and result.stdout == b"ok"


def main():
    os.chdir(ROOT)
    cli = tailscale()
    origin = mobile_origin(cli)
    if sys.argv[1:] == ["pair"]:
        pair(origin, settings()["ORBIT_TOKEN"])
        return
    check_serve_port(read_status(cli, "serve", "status"))
    with socket.socket() as probe:
        try:
            # Allow a restart while connections from the previous server drain.
            probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            probe.bind(("127.0.0.1", PORT))
            probe.listen()
        except OSError as exc:
            raise ValueError(f"Local port {PORT} is busy. Stop the existing Orbit instance before using make mobile.") from exc
    for tool in ["cargo", "docker", "swiftc"]:
        if not shutil.which(tool):
            raise ValueError(f"Install {tool} before running make mobile. See the mobile prerequisites in README.md.")
    init_env()
    env = settings()
    if not env.get("ORBIT_TENANT_ID") or len(env.get("ORBIT_TOKEN", "")) < 32:
        raise ValueError("Complete ORBIT_TENANT_ID and ORBIT_TOKEN in your existing .env.")
    mac_url = CONFIG / "mac-url"
    if mac_url.exists() and mac_url.read_text().strip() != LOCAL:
        raise ValueError(f"Your companion is configured for another server. Set {mac_url} to {LOCAL} to use this Mac.")
    if env.get("DATABASE_URL") == "postgres://orbit:orbit-dev-only@127.0.0.1:54329/orbit":
        subprocess.run(["make", "db"], check=True)
    subprocess.run(["make", "mac-setup"], check=True)
    subprocess.run(["cargo", "build", "-p", "orbit-server", "-p", "orbit-cli"], check=True, env=env)
    metadata = subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1"], env=env)
    binaries = Path(json.loads(metadata)["target_directory"]) / "debug"
    host = origin.split("/")[2].split(":")[0]
    env.update(ORBIT_BIND=f"127.0.0.1:{PORT}", ORBIT_PUBLIC_URL=origin, ORBIT_LOCAL_MCP="1",
               ORBIT_ALLOWED_HOSTS=env.get("ORBIT_ALLOWED_HOSTS", "localhost,127.0.0.1,::1") + "," + host,
               ORBIT_MAC_TOKEN_FILE=str(CONFIG / "mac-token"), ORBIT_SETUP_BIN=str(binaries / "orbit"),
               ORBIT_BACKUP_COMPOSE_FILE=str(ROOT / "docker-compose.yml"))
    with contextlib.ExitStack() as stack:
        server = stack.enter_context(child([str(binaries / "orbit-server")], env=env))
        wait_for([server], lambda: healthy(LOCAL), "Orbit startup", 120)
        serve = stack.enter_context(child([cli, "serve", f"--https={PORT}", LOCAL]))
        workers = [server, serve]
        wait_for(workers, lambda: healthy(origin), "private HTTPS (follow Tailscale's enable-HTTPS prompt if shown)", 180)
        print(f"Orbit: {origin}/ui · Pair devices from Security on your Mac.", flush=True)
        print("Keep this terminal open. Ctrl-C stops mobile access.", flush=True)
        while all(p.poll() is None for p in workers):
            time.sleep(1)
        raise ValueError("A mobile service stopped. Review its output above and rerun make mobile.")


if __name__ == "__main__":
    def stop(signum, frame):
        raise KeyboardInterrupt
    signal.signal(signal.SIGTERM, stop)
    try:
        main()
    except KeyboardInterrupt:
        pass
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError, http.client.HTTPException) as exc:
        sys.exit(f"Orbit mobile: {exc}")
