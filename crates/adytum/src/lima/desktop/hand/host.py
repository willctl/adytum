#!/usr/bin/env python3
"""The Adytum hand's native host, and the client the adytum command runs.

Firefox starts this as `host.py <manifest> <extension id>` when the hand
connects. It then serves a Unix socket in a folder only the cell's user can
open, hands each request to the extension and passes its answer back.
Nothing listens on a port.

`host.py call` is the other end: it reads one request on stdin, asks through
the socket and prints the answer as one line of JSON.
"""

import itertools
import json
import os
import socket
import struct
import sys
import threading

FOLDER = os.path.expanduser("~/.adytum-hand")
SOCKET = os.path.join(FOLDER, "socket")


def host():
    os.makedirs(FOLDER, mode=0o700, exist_ok=True)
    os.chmod(FOLDER, 0o700)
    try:
        os.unlink(SOCKET)
    except FileNotFoundError:
        pass
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    old = os.umask(0o177)
    server.bind(SOCKET)
    os.umask(old)
    server.listen(16)

    out = threading.Lock()
    lock = threading.Lock()
    waiting = {}
    ids = itertools.count(1)

    def send(message):
        data = json.dumps(message, separators=(",", ":")).encode()
        with out:
            sys.stdout.buffer.write(struct.pack("@I", len(data)))
            sys.stdout.buffer.write(data)
            sys.stdout.buffer.flush()

    def from_firefox():
        while True:
            head = sys.stdin.buffer.read(4)
            if len(head) < 4:
                # Firefox closed the port: the extension or the browser went away.
                os._exit(0)
            body = sys.stdin.buffer.read(struct.unpack("@I", head)[0])
            message = json.loads(body)
            with lock:
                slot = waiting.pop(message.pop("id", None), None)
            if slot:
                slot["answer"] = message
                slot["done"].set()

    def serve(conn):
        with conn:
            stream = conn.makefile("rwb")
            try:
                request = json.loads(stream.readline())
                timeout = float(request.get("timeout", 60))
            except ValueError:
                stream.write(b'{"ok":false,"error":"the request was not JSON"}\n')
                stream.flush()
                return
            key = next(ids)
            slot = {"done": threading.Event(), "answer": None}
            with lock:
                waiting[key] = slot
            send({"id": key, "action": request.get("action"), "args": request.get("args") or {}})
            if slot["done"].wait(timeout):
                answer = slot["answer"]
            else:
                with lock:
                    waiting.pop(key, None)
                answer = {"ok": False, "error": f"the browser did not answer within {timeout:.0f} s"}
            stream.write(json.dumps(answer, separators=(",", ":")).encode() + b"\n")
            stream.flush()

    threading.Thread(target=from_firefox, daemon=True).start()
    while True:
        conn, _ = server.accept()
        threading.Thread(target=serve, args=(conn,), daemon=True).start()


def call():
    request = json.load(sys.stdin)
    conn = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        conn.connect(SOCKET)
    except (FileNotFoundError, ConnectionRefusedError):
        print(json.dumps({"ok": False, "code": "no_browser", "error": "no Firefox with the Adytum hand is running in this cell"}))
        return 0
    conn.settimeout(float(request.get("timeout", 60)) + 10)
    stream = conn.makefile("rwb")
    stream.write(json.dumps(request).encode() + b"\n")
    stream.flush()
    line = stream.readline()
    sys.stdout.write(line.decode() if line else json.dumps({"ok": False, "error": "the host closed without an answer"}) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(call() if sys.argv[1:2] == ["call"] else host())
