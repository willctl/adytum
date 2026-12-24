# Adytum's proxy port in a sealed cell. It listens on the cell's own loopback
# and carries each connection over its stdin and stdout to the machine that
# started it, which decides where the connection may go. Nothing is decided
# here: a program in the cell can stop this or answer in its place, and still
# has no other way out.
#
# A frame is a kind byte, a 4-byte connection number, a 4-byte length and the
# bytes. A side sends at most WINDOW bytes of one connection that the other has
# not taken yet, so one slow connection does not hold the others up.
import os
import queue
import socket
import struct
import sys
import threading

READY, OPEN, DATA, END, CLOSE, TAKEN = range(6)
HEAD = struct.Struct(">BII")
WINDOW = 256 * 1024
CHUNK = 16 * 1024
MOST = 128

connections = {}
table = threading.Lock()
output = threading.Lock()


def send(kind, number, payload=b""):
    data = memoryview(HEAD.pack(kind, number, len(payload)) + payload)
    with output:
        while data:
            data = data[os.write(1, data):]


class Connection:
    def __init__(self, number, sock):
        self.number = number
        self.sock = sock
        self.inbox = queue.Queue()
        self.room = threading.Condition()
        self.credit = WINDOW
        self.closed = False
        self.halves = 2

    def start(self):
        for half in (self.up, self.down):
            threading.Thread(target=self.half, args=(half,), daemon=True).start()

    def half(self, work):
        try:
            work()
        except OSError:
            self.stop()
        with self.room:
            self.halves -= 1
            last = self.halves == 0
        if last:
            with table:
                connections.pop(self.number, None)
            self.sock.close()
            # A connection that ended well has said END both ways already.
            if self.closed:
                send(CLOSE, self.number)

    def stop(self):
        with self.room:
            self.closed = True
            self.room.notify_all()
        self.inbox.put(None)
        try:
            self.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass

    def up(self):
        while True:
            data = self.sock.recv(CHUNK)
            if not data:
                return send(END, self.number)
            with self.room:
                while self.credit < len(data) and not self.closed:
                    self.room.wait()
                if self.closed:
                    return
                self.credit -= len(data)
            send(DATA, self.number, data)

    def down(self):
        while True:
            data = self.inbox.get()
            if data is None:
                return self.sock.shutdown(socket.SHUT_WR)
            self.sock.sendall(data)
            send(TAKEN, self.number, struct.pack(">I", len(data)))

    def taken(self, count):
        with self.room:
            self.credit += count
            self.room.notify_all()


def accept(listener):
    number = 0
    while True:
        sock, _ = listener.accept()
        with table:
            full = len(connections) >= MOST
            if not full:
                number += 1
                connection = connections[number] = Connection(number, sock)
        if full:
            sock.close()
            continue
        send(OPEN, number)
        connection.start()


def read_exact(count):
    data = b""
    while len(data) < count:
        chunk = os.read(0, count - len(data))
        if not chunk:
            # The other side is gone, and every connection with it.
            os._exit(0)
        data += chunk
    return data


def main():
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        listener.bind(("127.0.0.1", int(sys.argv[1])))
    except OSError as error:
        sys.exit("adytum: port %s on the cell's loopback is taken: %s" % (sys.argv[1], error))
    listener.listen(64)
    send(READY, 0)
    threading.Thread(target=accept, args=(listener,), daemon=True).start()
    while True:
        kind, number, length = HEAD.unpack(read_exact(HEAD.size))
        payload = read_exact(length)
        with table:
            connection = connections.get(number)
        if connection is None:
            continue
        if kind == DATA:
            connection.inbox.put(payload)
        elif kind == END:
            connection.inbox.put(None)
        elif kind == CLOSE:
            connection.stop()
        elif kind == TAKEN:
            connection.taken(struct.unpack(">I", payload)[0])


main()
