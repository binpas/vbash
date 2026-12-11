#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Talks to the VM's QEMU monitor.

    qmp.py query-status
    qmp.py screendump FILE.png
    qmp.py keys spc ret ...        one key press each
    qmp.py combo meta_l r          keys held together
    qmp.py type TEXT               types ASCII text
    qmp.py powerdown | quit
"""
import json
import os
import socket
import sys
import time

SOCKET = os.environ.get("VM_QMP") or os.path.join(os.environ.get("VBASH_VM_DIR") or os.path.expanduser("~/vm/vbash-win"), "qmp.sock")

SHIFTED = {'!': '1', '@': '2', '#': '3', '$': '4', '%': '5', '^': '6', '&': '7', '*': '8', '(': '9', ')': '0',
           '_': 'minus', '+': 'equal', '{': 'bracket_left', '}': 'bracket_right', ':': 'semicolon', '"': 'apostrophe',
           '<': 'comma', '>': 'dot', '?': 'slash', '|': 'backslash', '~': 'grave_accent'}
PLAIN = {' ': 'spc', '-': 'minus', '=': 'equal', '[': 'bracket_left', ']': 'bracket_right', ';': 'semicolon',
         "'": 'apostrophe', ',': 'comma', '.': 'dot', '/': 'slash', '\\': 'backslash', '`': 'grave_accent', '\n': 'ret'}


class Qmp:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(5)
        try:
            self.sock.connect(path)
            self.file = self.sock.makefile("rw")
            self.read()  # greeting
            self.run("qmp_capabilities")
        except TimeoutError:
            raise SystemExit(f"{path}: no answer within 5 seconds")

    def read(self):
        while True:
            try:
                line = self.file.readline()
            except TimeoutError:
                raise SystemExit("QMP: no answer within 5 seconds")
            message = json.loads(line)
            if "event" not in message:
                return message

    def run(self, command, **arguments):
        self.file.write(json.dumps({"execute": command, "arguments": arguments}) + "\n")
        self.file.flush()
        reply = self.read()
        if "error" in reply:
            raise SystemExit(f"{command}: {reply['error']['desc']}")
        return reply.get("return")


def key(name, shift=False):
    keys = [{"type": "qcode", "data": "shift"}] if shift else []
    return keys + [{"type": "qcode", "data": name}]


def main(argv):
    qmp = Qmp(SOCKET)
    command, rest = argv[0], argv[1:]
    if command == "screendump":
        qmp.run("screendump", filename=os.path.abspath(rest[0]), format="png")
    elif command == "keys":
        for name in rest:
            qmp.run("send-key", keys=key(name))
    elif command == "combo":
        qmp.run("send-key", keys=[{"type": "qcode", "data": name} for name in rest])
    elif command == "type":
        for ch in " ".join(rest):
            if ch.isalpha():
                qmp.run("send-key", keys=key(ch.lower(), ch.isupper()))
            elif ch.isdigit():
                qmp.run("send-key", keys=key(ch))
            elif ch in SHIFTED:
                qmp.run("send-key", keys=key(SHIFTED[ch], True))
            else:
                qmp.run("send-key", keys=key(PLAIN[ch]))
            # Faster typing drops characters in Windows Terminal.
            time.sleep(0.03)
    elif command == "powerdown":
        qmp.run("system_powerdown")
    else:
        print(json.dumps(qmp.run(command)))


if __name__ == "__main__":
    main(sys.argv[1:])
