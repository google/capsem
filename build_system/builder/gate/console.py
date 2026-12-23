"""The operator's view of a run, which is never the run's evidence.

Every step keeps its own log and the run keeps its journal, so losing the
terminal loses a view and nothing else. A closed console used to end the run:
an agent session that started `just test` went away, the next write raised
`BrokenPipeError`, and a healthy contract suite was recorded as failed with
ninety-six steps skipped behind it.
"""

from __future__ import annotations

import errno
import os
from typing import TextIO

#: What a vanished reader looks like: the pipe closed, or the terminal gone.
_READER_GONE = frozenset({errno.EPIPE, errno.EIO})


def show(stream: TextIO, text: str) -> None:
    """Write to the operator's console, if anybody is still reading it."""
    try:
        stream.write(text)
        stream.flush()
    except OSError as error:
        if error.errno not in _READER_GONE:
            raise
        _discard(stream)


def _discard(stream: TextIO) -> None:
    """Point a console nobody reads at the null device.

    The descriptor is replaced rather than the stream closed: the buffer still
    holds the refused text and would raise again on the next write and at
    interpreter exit, and code that prints to the same stream directly would
    meet a closed file.
    """
    null = os.open(os.devnull, os.O_WRONLY | os.O_CLOEXEC)
    try:
        os.dup2(null, stream.fileno())
    finally:
        os.close(null)
    stream.flush()
