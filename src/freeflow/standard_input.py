"""Wait on standard input without holding up the rest of the program.

The app keeps our standard input open and closes it to say stop, so a thread
reads it all the time. On Windows everything else that touches a pipe waits
until that read is over, and many libraries look at standard input when they
load (NumPy, ONNX Runtime and PortAudio among them). They would load only once
the app had gone: the task never started, and the microphone heard nothing.
"""

from __future__ import annotations

import os
from typing import BinaryIO


def take() -> BinaryIO:
    """The real standard input, for one reader. What the rest of the process,
    and every program it starts, sees from now on is an empty one."""
    mine = os.dup(0)
    empty = os.open(os.devnull, os.O_RDONLY)
    os.dup2(empty, 0)  # on Windows this also changes the process's standard handle
    os.close(empty)
    return os.fdopen(mine, "rb")
