#!/usr/bin/env -S uv run --quiet --script
# /// script
# requires-python = ">=3.12"
# ///
"""Docstring stays."""

# normal comment stripped
def add(a: int, b: int) -> int:
    # noqa: E501
    return a + b  # trailing stripped
