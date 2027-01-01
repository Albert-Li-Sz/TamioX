#!/usr/bin/env python3
"""Run TamioX's opt-in SSH tests against disposable local OpenSSH servers."""

import json
import os
from pathlib import Path
import pwd
import re
import select
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
SSHD = "/usr/sbin/sshd"
KEYGEN = "/usr/bin/ssh-keygen"
SSH_TESTS = ("ssh::tests::loopback", "batch::tests::loopback_batch_exit_output_and_stop")
SFTP_TESTS = ("files::tests::sftp_fixture",)


def build_tests():
    # Build once, before generating keys or starting any servers. Let Cargo
    # acquire its own lock and locate the binary even with a custom target dir.
    print("Building the Rust test binary...", flush=True)
    result = subprocess.run(
        ["cargo", "test", "--locked", "--manifest-path", "src-tauri/Cargo.toml",
         "--bin", "tamiox", "--no-run", "--message-format=json-render-diagnostics"],
        cwd=ROOT, stdout=subprocess.PIPE, check=True,
    )
    for line in result.stdout.splitlines():
        artifact = json.loads(line)
        if (artifact["reason"] == "compiler-artifact"
                and artifact["target"]["name"] == "tamiox"
                and artifact["profile"]["test"] and artifact["executable"]):
            return Path(artifact["executable"])
    raise RuntimeError("Cargo did not produce a TamioX test binary.")


def keygen(work, *args):
    result = subprocess.run(
        [KEYGEN, *args], cwd=work, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=15, check=True,
    )
    return result.stdout.decode()


def shell_config(work):
    # The PTY test needs a shell and both directions of TCP forwarding. Start
    # in the disposable home and keep interactive history and startup files out.
    server = next((path for path in (
        "/usr/libexec/sftp-server", "/usr/lib/openssh/sftp-server",
        "/usr/libexec/openssh/sftp-server", "/usr/lib/ssh/sftp-server",
    ) if os.access(path, os.X_OK)), None)
    if not server:
        raise RuntimeError("Install the OpenSSH SFTP server for the SSH subsystem test.")
    launcher = work / "session.sh"
    launcher.write_text(f"""set -eu
cd {shlex.quote(str(work / "home"))}
exec 9>../active
case "${{SSH_ORIGINAL_COMMAND:-}}" in
    "{server} -R") exec {server} -R ;;
    '') exec /bin/sh -i ;;
    *) exec /bin/sh -c "$SSH_ORIGINAL_COMMAND" ;;
esac
""")
    # OpenSSH 9.x rejects the internal subsystem when ForceCommand
    # launches an external shell. Use the same read-only server on both paths.
    return f"""Subsystem sftp {server} -R
PermitTTY yes
AllowTcpForwarding yes
GatewayPorts no
PermitListen 127.0.0.1:*
PermitOpen 127.0.0.1:*
AllowStreamLocalForwarding no
ForceCommand /bin/sh {shlex.quote(str(launcher))}
"""


def configure(work, user, port, files):
    home = work / "home"
    home.mkdir(mode=0o700)
    for key in ("host", "login"):
        keygen(work, "-q", "-t", "ed25519", "-N", "", "-C", "loopback", "-f", key)
    pin = keygen(work, "-lf", "host.pub", "-E", "sha256").split()[1]
    alternate = ""
    if not files:
        # Exercise a saved host key that differs from libssh2's first choice.
        keygen(work, "-q", "-t", "ecdsa", "-b", "256", "-N", "", "-C", "loopback", "-f", "alternate")
        alternate = f'HostKey "{work}/alternate"\n'
    mode = (f"""Subsystem sftp internal-sftp
PermitTTY no
DisableForwarding yes
ForceCommand internal-sftp -d "{home}"
""" if files else shell_config(work))
    config = work / "sshd_config"
    config.write_text(f"""AddressFamily inet
ListenAddress 127.0.0.1
Port {port}
HostKey "{work}/host"
{alternate}PidFile "{work}/sshd.pid"
AuthorizedKeysFile "{work}/login.pub"
AllowUsers {user}@127.0.0.1
StrictModes yes
UseDNS no
UsePAM no
PermitRootLogin no
PasswordAuthentication no
KbdInteractiveAuthentication no
AuthenticationMethods publickey
PubkeyAuthentication yes
PermitUserEnvironment no
PermitUserRC no
PrintMotd no
PrintLastLog no
X11Forwarding no
AllowAgentForwarding no
SetEnv "HOME={home}" "ZDOTDIR={home}" "XDG_CONFIG_HOME={home}" HISTFILE=/dev/null BASH_ENV=/dev/null ENV=/dev/null "TMPDIR={home}"
{mode}""")
    # Nothing inherited from a developer's agent, remote test settings or vault.
    env = dict(HOME=str(home), TMPDIR=str(home), PATH="/usr/bin:/bin:/usr/sbin:/sbin")
    prefix = "TAMIOX_FILE_" if files else "TAMIO_TEST_"
    env.update({prefix + "USER": user, prefix + "PORT": str(port),
                prefix + "KEY": str(work / "login")})
    if files:
        env.update(TAMIOX_FILE_PIN=pin, TAMIOX_FILE_ROOT=str(home))
    else:
        other = keygen(work, "-lf", "alternate.pub", "-E", "sha256").split()[1]
        env.update(TAMIO_TEST_ED25519_PIN=pin, TAMIO_TEST_ECDSA_PIN=other)
        if os.environ.get("TAMIO_TEST_ZMODEM") == "1":
            for name in ("rz", "sz"):
                program = shutil.which(name)
                if not program:
                    raise RuntimeError("Install lrzsz and put rz and sz on PATH.")
                (home / name).symlink_to(Path(program).absolute())
            env["TAMIO_TEST_ZMODEM"] = "1"
        if os.environ.get("TAMIO_TEST_SLOW_STATS") == "1":
            env["TAMIO_TEST_SLOW_STATS"] = "1"
    return config, env


def wait_for_server(daemon, log, port):
    # Wait for our own sshd to confirm the bind, not just any process on this port.
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        status = log.read_text(errors="replace")
        if daemon.poll() is not None:
            if "Address already in use" in status:
                raise RuntimeError("Temporary port was taken. Retry the tests.")
            if "privilege separation directory" in status:
                raise RuntimeError("OpenSSH is missing its privilege separation directory.")
            raise RuntimeError("OpenSSH rejected the temporary configuration or could not start.")
        if f"Server listening on 127.0.0.1 port {port}." in status:
            return
        time.sleep(0.05)
    raise RuntimeError("Timed out waiting for the temporary SSH server.")


def run_test(binary, name, env, home):
    started = time.monotonic()
    try:
        result = subprocess.run(
            [binary, "--ignored", "--exact", name, "--test-threads=1"],
            env=env, cwd=home, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, timeout=90,
        )
    except subprocess.TimeoutExpired:
        print(f"FAIL  {name} (timed out after 90 seconds)", flush=True)
        return False
    # Never echo arbitrary SSH output, key material or panic payloads.
    output = result.stdout.decode(errors="replace")
    if result.returncode == 0 and "test result: ok. 1 passed;" in output:
        print(f"PASS  {name}", flush=True)
        if name == "ssh::tests::loopback" and "TAMIO_TEST_ZMODEM" in env:
            print("PASS  SSH PTY rz and sz round trip with immediate shell input")
        if name == "ssh::tests::loopback" and "TAMIO_TEST_SLOW_STATS" in env:
            print("PASS  silent container stats fixture over SSH, 30 s deadline, "
                  f"list retained and reused connection recovered (SSH suite {time.monotonic() - started:.1f} s)")
        return True
    location = re.search(r"panicked at ([a-zA-Z0-9_/.-]+\.rs:\d+:\d+)", output)
    error = location[1] if location else f"exit code {result.returncode}"
    if "running 0 tests" in output:
        error = "missing ignored test"
    print(f"FAIL  {name} ({error})", flush=True)
    return False


def run_group(binary, user, files):
    # StrictModes also checks the parents of the authorized keys file. Use a
    # private runtime directory or Cargo's output tree instead of a shared /tmp.
    parent = tempfile.gettempdir() if sys.platform == "darwin" else (
        os.environ.get("XDG_RUNTIME_DIR") or binary.parent
    )
    with tempfile.TemporaryDirectory(prefix="tamiox-loopback-", dir=parent) as temp:
        work = Path(temp).resolve()
        if re.search(r'[\x00-\x1f"%\\]', str(work)):
            raise RuntimeError("Use a temporary directory without SSH config metacharacters.")
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        if not 1024 < port <= 65535:
            raise RuntimeError("A high ephemeral port is required.")
        config, env = configure(work, user, port, files)
        # A cancellation test can close its SSH channel before the test's
        # sleep process exits. Its inherited FIFO writer closes on exit. Wait
        # for EOF instead of guessing PIDs or signalling unrelated processes.
        os.mkfifo(work / "active", 0o600)
        log = work / "server.log"
        with log.open("wb") as stderr, os.fdopen(
            os.open(work / "active", os.O_RDONLY | os.O_NONBLOCK), "rb", buffering=0
        ) as active:
            daemon = subprocess.Popen(
                [SSHD, "-D", "-e", "-f", config], cwd=work, env=env,
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=stderr,
                start_new_session=True,
            )
            try:
                wait_for_server(daemon, log, port)
                tests = SFTP_TESTS if files else SSH_TESTS
                failures = 0
                for name in tests:
                    if daemon.poll() is not None:
                        raise RuntimeError("The temporary SSH server stopped unexpectedly.")
                    failures += not run_test(binary, name, env, work / "home")
                return failures
            finally:
                if daemon.poll() is None:
                    daemon.terminate()
                    try:
                        daemon.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        daemon.kill()
                        daemon.wait()
                if active.read(1) is None and not select.select([active], [], [], 8)[0]:
                    raise RuntimeError("Timed out waiting for loopback commands to exit.")


def interrupt(*_):
    raise KeyboardInterrupt


def main():
    if os.getuid() == 0 or os.getuid() != os.geteuid():
        raise RuntimeError("Run as an ordinary user, without sudo.")
    user = pwd.getpwuid(os.getuid()).pw_name
    if not re.fullmatch(r"[a-zA-Z0-9_.-]+", user):
        raise RuntimeError("This login name cannot be safely used in AllowUsers.")
    if not all(os.access(path, os.X_OK) for path in (SSHD, KEYGEN)):
        raise RuntimeError("Install OpenSSH server and ssh-keygen before running these tests.")
    binary = build_tests()
    os.umask(0o077)
    failures = 0
    for files in (False, True):
        try:
            failures += run_group(binary, user, files)
        except (OSError, subprocess.SubprocessError, RuntimeError) as error:
            group = "SFTP" if files else "SSH"
            detail = str(error) if isinstance(error, RuntimeError) else type(error).__name__
            print(f"FAIL  {group} fixture ({detail})", file=sys.stderr)
            failures += 1
    return int(failures > 0)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupt)
    signal.signal(signal.SIGHUP, interrupt)
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit("Interrupted. Disposable fixtures cleaned up.")
    except subprocess.CalledProcessError:
        sys.exit("Rust test build failed.")
    except (OSError, RuntimeError) as error:
        sys.exit(str(error))
