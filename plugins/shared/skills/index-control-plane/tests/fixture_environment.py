"""Scope environment overrides to the keys used by one controller fixture."""

import os
from contextlib import contextmanager


@contextmanager
def fixture_environment(values: dict[str, str]):
    # Keep the native mapping for Windows key folding and child inheritance.
    # A global clear would lose unrelated empty entries such as Git config values.
    previous = {key: os.environ.get(key) for key in values}
    try:
        os.environ.update(values)
        yield
    finally:
        for key, original in previous.items():
            if original is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = original
