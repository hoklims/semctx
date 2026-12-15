"""Scope environment overrides to the keys used by one controller fixture."""

import os
from contextlib import contextmanager


@contextmanager
def fixture_environment(values: dict[str, str]):
    # Keep the native mapping for Windows key folding and child inheritance.
    # A global clear would lose unrelated empty entries such as Git config values.
    previous = {key: os.environ.get(key) for key in values}
    # The Windows CRT treats an empty assignment as deletion. Reject the
    # entire override before Python and the inherited environment can diverge.
    if os.name == "nt" and ("" in previous.values() or "" in values.values()):
        raise ValueError("fixture_environment cannot set or restore an empty variable on Windows")
    try:
        os.environ.update(values)
        yield
    finally:
        for key, original in previous.items():
            if original is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = original
