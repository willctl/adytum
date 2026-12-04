# Adytum's agent in a Firecracker cell. It runs as root in the guest, listens
# on vsock port 52 (below 1024, so no other user can take it), and runs one
# command per connection from the host (CID 2) and from nowhere else.
#
# A request is a 4-byte big-endian length and a JSON object: "argv", "env"
# (pairs) and "user". Then frames both ways: a kind byte, a 4-byte big-endian
# length, the bytes. To the agent: 0 is stdin, and an empty 0 ends it. From
# the agent: 1 is stdout, 2 is stderr, 3 is the exit code (4 bytes, signed).
import json
import os
import pwd
import socket
import struct
import subprocess
import threading

PORT = 52
PATH = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"


def read_exact(conn, n):
    data = b""
    while len(data) < n:
        chunk = conn.recv(n - len(data))
        if not chunk:
            return None
        data += chunk
    return data


def serve(conn):
    lock = threading.Lock()

    def send(kind, payload):
        with lock:
            conn.sendall(struct.pack(">BI", kind, len(payload)) + payload)

    def refuse(code, message):
        send(2, ("adytum: " + message + "\n").encode())
        send(3, struct.pack(">i", code))

    head = read_exact(conn, 4)
    if head is None:
        return
    req = json.loads(read_exact(conn, struct.unpack(">I", head)[0]) or b"{}")
    try:
        user = pwd.getpwnam(req.get("user", "cell"))
    except KeyError:
        return refuse(126, "no such user in the cell")
    home = user.pw_dir if os.path.isdir(user.pw_dir) else "/"
    env = {"HOME": home, "PATH": PATH, "LANG": "C.UTF-8", "USER": user.pw_name, "LOGNAME": user.pw_name}
    env.update({key: value for key, value in req.get("env", [])})
    try:
        proc = subprocess.Popen(
            req["argv"],
            env=env,
            cwd=home,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
            user=user.pw_uid,
            group=user.pw_gid,
            extra_groups=[],
            umask=0o022,
        )
    except OSError as e:
        return refuse(127 if isinstance(e, FileNotFoundError) else 126, f"{req['argv'][0]}: {e.strerror}")

    def pump(src, kind):
        while chunk := os.read(src.fileno(), 65536):
            try:
                send(kind, chunk)
            except OSError:
                pass

    def feed():
        # Stdin until its end, then the connection until it closes: a host
        # that goes away takes a command that still runs with it.
        stdin = proc.stdin
        try:
            while (frame := read_exact(conn, 5)) is not None:
                size = struct.unpack(">BI", frame)[1]
                data = read_exact(conn, size) if size else b""
                if stdin is None or data is None:
                    continue
                if size == 0:
                    stdin.close()
                    stdin = None
                    continue
                try:
                    stdin.write(data)
                    stdin.flush()
                except OSError:
                    stdin = None
        except OSError:
            pass
        if proc.poll() is None:
            try:
                os.killpg(proc.pid, 9)
            except OSError:
                pass

    threading.Thread(target=feed, daemon=True).start()
    outs = [threading.Thread(target=pump, args=(proc.stdout, 1)), threading.Thread(target=pump, args=(proc.stderr, 2))]
    for t in outs:
        t.start()
    code = proc.wait()
    for t in outs:
        t.join()
    send(3, struct.pack(">i", code if code >= 0 else 128 - code))


def main():
    server = socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)
    server.bind((socket.VMADDR_CID_ANY, PORT))
    server.listen()
    while True:
        conn, (cid, _) = server.accept()
        if cid != socket.VMADDR_CID_HOST:
            conn.close()
            continue

        def run(c=conn):
            with c:
                try:
                    serve(c)
                except (OSError, ValueError, KeyError, TypeError):
                    pass

        threading.Thread(target=run, daemon=True).start()


main()
