#!/usr/bin/env python3
"""Tiny UI automation helpers for the Scrap Mechanic window (dev only)."""
import ctypes
import sys
import time
from ctypes import wintypes

user32 = ctypes.windll.user32


def focus_game():
    # find window by title/class
    hwnd = user32.FindWindowW(None, "Scrap Mechanic")
    if not hwnd:
        # enumerate top windows
        res = []
        enum_proc = ctypes.WINFUNCTYPE(ctypes.c_bool, wintypes.HWND, wintypes.LPARAM)

        def cb(h, l):
            buf = ctypes.create_unicode_buffer(256)
            user32.GetWindowTextW(h, buf, 256)
            if "Scrap Mechanic" in buf.value:
                res.append(h)
            return True
        user32.EnumWindows(enum_proc(cb), 0)
        hwnd = res[0] if res else 0
    if hwnd:
        user32.ShowWindow(hwnd, 9)
        user32.SetForegroundWindow(hwnd)
        time.sleep(0.3)
    return hwnd


def click(x, y):
    user32.SetCursorPos(int(x), int(y))
    time.sleep(0.05)
    user32.mouse_event(0x0002, 0, 0, 0, 0)  # LEFTDOWN
    time.sleep(0.05)
    user32.mouse_event(0x0004, 0, 0, 0, 0)  # LEFTUP
    time.sleep(0.15)


def key(vk, up=False):
    user32.keybd_event(vk, 0, 2 if up else 0, 0)
    time.sleep(0.05)


def press(vk, hold=0.08):
    key(vk)
    time.sleep(hold)
    key(vk, up=True)
    time.sleep(0.1)


if __name__ == "__main__":
    focus_game()
    cmd = sys.argv[1]
    if cmd == "click":
        click(int(sys.argv[2]), int(sys.argv[3]))
    elif cmd == "press":
        press(int(sys.argv[2], 0))
    elif cmd == "type":
        # simple ASCII typing via keybd_event is omitted; not needed here
        pass
