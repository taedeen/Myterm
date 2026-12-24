#!/usr/bin/env python3
"""End-to-end test of the myterm command line, run in CI.

A sync server with SSH certificates on, two devices (A creates the vault and
adds a host, B joins with the "certs" scope), the local sshd made to trust
MyTerm certificates, then B connects interactively (host key prompt, shell),
runs a command, and uses `myterm run`. Then a runner joins, A schedules two
jobs on it (a one-off and a "run now"), the runner approves and runs them,
and A reads the results.

    python3 crates/cli/tests/e2e.py target/release/myterm
Needs: pexpect, openssh-server running on 127.0.0.1:22, passwordless sudo.
"""

import getpass
import json
import os
import subprocess
import sys
import tempfile
import time
import urllib.request

import pexpect

BIN = os.path.abspath(sys.argv[1])
ROOT = tempfile.mkdtemp(prefix="myterm-e2e-")
USER = getpass.getuser()
TOKEN = "e2e-server-token-0123456789abcdef"
PASSWORD = "correct horse battery staple"
URL = "http://127.0.0.1:7341"
A = os.path.join(ROOT, "device-a")
B = os.path.join(ROOT, "device-b")
R = os.path.join(ROOT, "runner")


def env(home):
    e = dict(os.environ, MYTERM_HOME=home, MYTERM_RUNNER_HOME=R, TERM="xterm-256color")
    e.pop("XDG_RUNTIME_DIR", None)
    return e


def interact(home, args, steps, timeout=90):
    """Runs myterm in a pseudo-terminal: steps = [(expect, send), ...]."""
    print(f"\n$ myterm {' '.join(args)}", flush=True)
    child = pexpect.spawn(BIN, args, env=env(home), encoding="utf-8", timeout=timeout, dimensions=(30, 120))
    child.logfile_read = sys.stdout
    for want, send in steps:
        child.expect(want)
        if send is not None:
            child.send(send)
    child.expect(pexpect.EOF)
    child.close()
    assert child.exitstatus == 0, f"myterm {args} exited {child.exitstatus}"
    return child.before


def run(home, args):
    print(f"\n$ myterm {' '.join(args)}", flush=True)
    r = subprocess.run([BIN, *args], env=env(home), capture_output=True, text=True, timeout=120, stdin=subprocess.DEVNULL)
    print(r.stdout, r.stderr, sep="", flush=True)
    assert r.returncode == 0, f"myterm {args} exited {r.returncode}"
    return r.stdout


def main():
    data = os.path.join(ROOT, "server")
    os.makedirs(data)
    server = subprocess.Popen(
        [sys.executable, "server/myterm_sync/server.py", "--db", os.path.join(data, "sync.db"), "--host", "127.0.0.1"],
        env=dict(os.environ, MYTERM_SYNC_TOKEN=TOKEN, MYTERM_SYNC_CERT_PRINCIPALS=USER, MYTERM_SYNC_CERT_HOURS="1"),
    )
    try:
        for _ in range(50):
            try:
                urllib.request.urlopen(URL + "/v1/health", timeout=1)
                break
            except OSError:
                time.sleep(0.2)

        # Device A starts the vault and adds a host from an OpenSSH config.
        interact(A, ["join", URL, "--name", "e2e", "--scope", "full", "--create"], [
            ("Server token", TOKEN + "\r"),
            ("Master password: ", PASSWORD + "\r"),
            ("Master password again: ", PASSWORD + "\r"),
            ("Joined vault e2e", None),
        ])
        cfg = os.path.join(ROOT, "ssh_config")
        with open(cfg, "w") as f:
            f.write(f"Host loc\n    HostName 127.0.0.1\n    User {USER}\n")
        run(A, ["import", cfg])
        run(A, ["set", "loc", "--certificate", "on", "--tags", "e2e"])
        run(A, ["sync"])

        # Device B joins with the default server scope and gets a certificate.
        out = interact(B, ["join", URL, "--name", "e2e", "--scope", "certs"], [
            ("Server token", TOKEN + "\r"),
            ("Master password: ", PASSWORD + "\r"),
            ("SSH certificate issued", None),
        ])
        hosts = json.loads(run(B, ["hosts", "--json"]))
        assert [h["label"] for h in hosts] == ["loc"] and hosts[0]["certificate"], hosts
        status = run(B, ["status"])
        assert "certs" in status and "Certificate: myterm:" in status, status

        # This runner's sshd trusts the sync server's CA.
        run(B, ["cert", "--trust"])

        # Interactive session: host key prompt, a shell, a command, exit.
        interact(B, ["ssh", "loc"], [
            ("Trust this host key\\?", "y\r"),
            ("myterm │ loc", "echo E2E-$((40+2))\r"),
            ("E2E-42", "exit\r"),
        ])

        # The host key is remembered: non-interactive use works now.
        out = run(B, ["ssh", "loc", "--", "echo", "run-ok"])
        assert "run-ok" in out, out
        out = run(B, ["run", "echo from-$(hostname)", "--tag", "e2e"])
        assert "── loc (exit 0) ──" in out, out

        # History recorded on B reaches A through the sync server.
        run(B, ["sync"])
        run(A, ["sync"])

        runner_jobs()
        phone_approval()
        print("\nE2E OK", flush=True)
    finally:
        server.terminate()


def runner_jobs():
    # The runner is a device of its own (certs scope), in its own folder.
    interact(R, ["runner", "join", URL, "--name", "e2e"], [
        ("Server token", TOKEN + "\r"),
        ("Master password: ", PASSWORD + "\r"),
        ("SSH certificate issued", None),
    ])
    with open(os.path.join(R, "meta.json")) as f:
        rid = json.load(f)["deviceId"]
    devices = run(A, ["devices"])
    assert "MyTerm runner on" in devices, devices

    at = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 75))
    run(A, ["jobs", "add", "e2e-once", "--command", "echo once-$((6*7))", "--tag", "e2e", "--at", at, "--runner", rid])
    run(A, ["jobs", "add", "e2e-yearly", "--command", "echo now-$((6*7)); uname -s", "--host", "loc",
            "--cron", "0 4 1 1 *", "--tz", "Europe/London", "--runner", rid])
    out = run(A, ["jobs", "list"])
    assert "e2e-once" in out and "e2e-yearly" in out, out

    # Not approved yet: the runner says so.
    out = run(R, ["runner", "status"])
    assert "needs approval" in out, out
    run(R, ["runner", "approve", "e2e-once", "--yes"])
    out = run(R, ["runner", "approve", "e2e-yearly", "--for", "7d", "--yes"])
    assert "127.0.0.1:22" in out, out

    # A one-off approval can't be longer than 96 hours.
    r = subprocess.run([BIN, "runner", "approve", "e2e-once", "--for", "5d", "--yes"], env=env(R), capture_output=True, text=True, timeout=60, stdin=subprocess.DEVNULL)
    assert r.returncode != 0 and "96" in (r.stdout + r.stderr), r

    pw = os.path.join(ROOT, "runner-password")
    with open(pw, "w") as f:
        f.write(PASSWORD + "\n")
    os.chmod(pw, 0o600)
    log = open(os.path.join(ROOT, "runner.log"), "w")
    runner = subprocess.Popen([BIN, "runner", "start", "--password-file", pw], env=env(R), stdout=log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
    try:
        run(A, ["jobs", "run-now", "e2e-yearly"])
        want = {"e2e-once": "once-42", "e2e-yearly": "now-42"}
        deadline = time.time() + 240
        while want and time.time() < deadline:
            time.sleep(10)
            for name in list(want):
                out = run(A, ["jobs", "runs", name, "--verbose"])
                if want[name] in out:
                    assert " ok " in out and "── loc (exit 0) ──" in out, out
                    del want[name]
        assert runner.poll() is None, "the runner stopped"
    finally:
        runner.terminate()
        code = runner.wait(timeout=30)
        log.close()
        print(open(os.path.join(ROOT, "runner.log")).read(), flush=True)
    assert not want, f"no successful run seen for {list(want)}"
    assert code == 0, f"runner exited {code} on SIGTERM"
    audit = run(R, ["audit"])
    assert "job_approved" in audit and "job_run" in audit, audit


def runner_status():
    return run(R, ["runner", "status"])


def openssl_key(name):
    key = os.path.join(ROOT, name + ".pem")
    subprocess.run(["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout", "-out", key], check=True)
    der = subprocess.run(["openssl", "ec", "-in", key, "-pubout", "-conv_form", "uncompressed", "-outform", "DER"], check=True, capture_output=True).stdout
    return key, der[-65:].hex()


def phone_sign(key, job, seconds, tag):
    """What the phone does: ask for the bytes, sign them (DER ECDSA P-256), store."""
    now = int(time.time())
    req = json.loads(run(A, ["__approval-request", job, str(now), str(now + seconds)]))
    msg, sig, payload = (os.path.join(ROOT, f"{tag}.{x}") for x in ("msg", "sig", "json"))
    with open(msg, "wb") as f:
        f.write(bytes.fromhex(req["message"]))
    with open(payload, "w") as f:
        f.write(req["payload"])
    subprocess.run(["openssl", "dgst", "-sha256", "-sign", key, "-out", sig, msg], check=True)
    run(A, ["__approval-record", payload, sig])


def phone_approval():
    # Device A stands in for a phone: its approval key, made with openssl.
    key, public = openssl_key("phone")
    other, _ = openssl_key("other")
    run(A, ["__approval-key", public])
    with open(os.path.join(R, "meta.json")) as f:
        rid = json.load(f)["deviceId"]
    run(A, ["jobs", "add", "e2e-phone", "--command", "echo phone-$((6*7))", "--host", "loc", "--cron", "0 4 1 1 *", "--tz", "UTC", "--runner", rid])

    # Signed before the runner trusts the key: doesn't count.
    phone_sign(key, "e2e-phone", 7 * 86400, "early")
    out = runner_status()
    assert "doesn't trust" in out, out

    # Trust it, comparing fingerprints.
    interact(R, ["runner", "trust"], [
        ("Fingerprint: ", None),
        ("Trust approvals signed by this key", "y\r"),
        ("Trusted", None),
    ])
    out = runner_status()
    assert "by " in out and "(phone)" in out, out

    # A signature by another key, or for longer than allowed, doesn't count.
    time.sleep(1.1)
    phone_sign(other, "e2e-phone", 7 * 86400, "forged")
    out = runner_status()
    assert "trusted key" in out and "(phone)" not in out, out
    now = int(time.time())
    r = subprocess.run([BIN, "__approval-request", "e2e-phone", str(now), str(now + 366 * 86400)], env=env(A), capture_output=True, text=True, timeout=60, stdin=subprocess.DEVNULL)
    assert r.returncode != 0 and "365 days" in r.stderr, r

    # Approved; withdrawn on the runner sticks even though the signed approval is still synced.
    time.sleep(1.1)
    phone_sign(key, "e2e-phone", 7 * 86400, "good")
    assert "(phone)" in runner_status()
    time.sleep(1.1)
    run(R, ["runner", "revoke", "e2e-phone"])
    out = runner_status()
    assert "needs approval" in out, out

    # Approved again, then withdrawn from the "phone".
    time.sleep(1.1)
    phone_sign(key, "e2e-phone", 7 * 86400, "again")
    assert "(phone)" in runner_status()
    time.sleep(1.1)
    run(A, ["jobs", "withdraw", "e2e-phone"])
    assert "needs approval" in runner_status()

    # Approved once more, and it runs.
    time.sleep(1.1)
    phone_sign(key, "e2e-phone", 3600 * 24, "final")
    pw = os.path.join(ROOT, "runner-password")
    log = open(os.path.join(ROOT, "runner2.log"), "w")
    runner = subprocess.Popen([BIN, "runner", "start", "--password-file", pw], env=env(R), stdout=log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
    ran = False
    try:
        run(A, ["jobs", "run-now", "e2e-phone"])
        deadline = time.time() + 200
        while time.time() < deadline and not ran:
            time.sleep(10)
            out = run(A, ["jobs", "runs", "e2e-phone", "--verbose"])
            ran = "phone-42" in out
        out = run(A, ["jobs", "show", "e2e-phone"])
        assert "(phone)" in out, out
    finally:
        runner.terminate()
        runner.wait(timeout=30)
        log.close()
        print(open(os.path.join(ROOT, "runner2.log")).read(), flush=True)
    assert ran, "the phone-approved job didn't run"


if __name__ == "__main__":
    main()
