"""Standard input that a thread waits on must not hold up the rest (standard_input.py)."""

import subprocess
import sys

import pytest

START = """
import subprocess, sys, threading, time
from freeflow import standard_input
mine = standard_input.take()
got = []
reader = threading.Thread(target=lambda: got.append(mine.read()), daemon=True)
reader.start()
time.sleep(0.2)
"""


def python(code, *, close=True, text=b"stop\n"):
    p = subprocess.Popen([sys.executable, "-c", START + code], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    try:
        p.stdin.write(text)
        p.stdin.flush()
        if close:
            p.stdin.close()
            p.stdin = None
        return p.communicate(timeout=20)[0] if close else p.stdout.readline()
    finally:
        p.kill()
        p.wait()


def test_the_reader_gets_everything_and_the_rest_sees_an_empty_input():
    out = python("reader.join(10)\nprint(got, repr(sys.stdin.read()))")
    assert out.strip() == b"[b'stop\\n'] ''"


def test_a_program_started_meanwhile_does_not_get_the_input():
    code = (
        "r = subprocess.run([sys.executable, '-c', 'import sys; print(repr(sys.stdin.read()))'], stdout=-1, timeout=15)\n"
        "print(r.stdout.strip(), flush=True)\ntime.sleep(30)"
    )
    assert python(code, close=False).strip() == b"b\"''\""


@pytest.mark.skipif(sys.platform != "win32", reason="only Windows makes the others wait")
def test_a_library_that_looks_at_standard_input_loads_while_the_app_is_open():
    # What a C runtime does when its library loads. Without take() this waits
    # until the app closes the input.
    code = (
        "import ctypes\nk = ctypes.windll.kernel32\nk.GetStdHandle.restype = ctypes.c_void_p\n"
        "k.GetFileType.argtypes = [ctypes.c_void_p]\n"
        "print(k.GetFileType(k.GetStdHandle(-10)), flush=True)\ntime.sleep(30)"
    )
    done = []
    import threading

    t = threading.Thread(target=lambda: done.append(python(code, close=False)), daemon=True)
    t.start()
    t.join(15)
    assert done and done[0].strip() == b"2"  # a character device: NUL
