# Adytum's side of a Firecracker cell's vsock: runs as root in the Lima cell,
# connects to the cell's socket, and carries one command to the agent and its
# stdin, stdout, stderr and exit code back. Arguments: the socket, the port,
# and the request as JSON. Its own failures exit 255.
import os
import socket
import struct
import sys
import threading


def fail(message):
    os.write(2, ("adytum: " + message + "\n").encode())
    os._exit(255)


sock, port, req = sys.argv[1], int(sys.argv[2]), sys.argv[3].encode()
conn = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
try:
    conn.connect(sock)
    conn.sendall(b"CONNECT %d\n" % port)
    line = b""
    while not line.endswith(b"\n") and len(line) < 64:
        byte = conn.recv(1)
        if not byte:
            fail("the cell's agent did not answer")
        line += byte
    if not line.startswith(b"OK "):
        fail("the cell's agent did not answer")
    conn.sendall(struct.pack(">I", len(req)) + req)
except OSError as e:
    fail("the cell's agent cannot be reached: " + str(e))


def feed():
    try:
        while chunk := os.read(0, 65536):
            conn.sendall(struct.pack(">BI", 0, len(chunk)) + chunk)
        conn.sendall(struct.pack(">BI", 0, 0))
    except OSError:
        pass


def exact(n):
    data = b""
    while len(data) < n:
        chunk = conn.recv(n - len(data))
        if not chunk:
            fail("the cell's agent closed the connection")
        data += chunk
    return data


threading.Thread(target=feed, daemon=True).start()
while True:
    kind, size = struct.unpack(">BI", exact(5))
    data = exact(size)
    if kind == 3:
        os._exit(struct.unpack(">i", data)[0] & 255)
    fd = 1 if kind == 1 else 2
    while data:
        data = data[os.write(fd, data) :]
