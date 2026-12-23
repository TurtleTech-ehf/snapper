#!/usr/bin/env python3
"""Adversarial checks for the staticlib archive walker."""

from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path


def load_repack():
    path = Path(__file__).with_name("repack-coff.py")
    spec = importlib.util.spec_from_file_location("repack_coff", path)
    if spec is None or spec.loader is None:
        raise RuntimeError("could not load repack-coff")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def ar_header(name: str, size: str) -> bytes:
    name_b = name.encode("ascii")[:16].ljust(16)
    size_b = size.encode("ascii")[:10].rjust(10)
    header = (
        name_b
        + b"0".rjust(12)
        + b"0".rjust(6)
        + b"0".rjust(6)
        + b"100644".rjust(8)
        + size_b
        + b"`\n"
    )
    if len(header) != 60:
        raise AssertionError(len(header))
    return header


class ParseArTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_repack()

    def test_even_and_odd_members_round_trip(self):
        even = b"abcd"
        odd = b"abc"
        data = (
            b"!<arch>\n"
            + ar_header("even.o", str(len(even)))
            + even
            + ar_header("odd.o", str(len(odd)))
            + odd
            + b"\n"
        )
        self.assertEqual(
            self.mod.parse_ar(data),
            [("even.o", even), ("odd.o", odd)],
        )

    def test_negative_sizes_are_rejected(self):
        for size in ("-60", "-61", "-1", "-000000060"):
            data = b"!<arch>\n" + ar_header("a.o", size) + b"\x00" * 8
            with self.subTest(size=size):
                with self.assertRaises(ValueError):
                    self.mod.parse_ar(data)

    def test_oversized_member_is_rejected(self):
        data = b"!<arch>\n" + ar_header("a.o", "9999999999") + b"abcd"
        with self.assertRaises(ValueError):
            self.mod.parse_ar(data)

    def test_odd_member_without_padding_is_rejected(self):
        data = b"!<arch>\n" + ar_header("odd.o", "3") + b"abc"
        with self.assertRaises(ValueError):
            self.mod.parse_ar(data)

    def test_truncated_header_is_rejected(self):
        data = b"!<arch>\n" + b"x" * 30
        with self.assertRaises(ValueError):
            self.mod.parse_ar(data)

    def test_corrupt_magic_is_rejected(self):
        header = bytearray(ar_header("a.o", "0"))
        header[58] = ord(" ")
        with self.assertRaises(ValueError):
            self.mod.parse_ar(b"!<arch>\n" + bytes(header))

    def test_bad_bsd_name_length_is_rejected(self):
        for length in ("99", "0", "-3", "x", "+2", ""):
            data = b"!<arch>\n" + ar_header(f"#1/{length}", "4") + b"abcd"
            with self.subTest(length=length):
                with self.assertRaises(ValueError):
                    self.mod.parse_ar(data)
        data = b"!<arch>\n" + ar_header("#1/4", "6") + b"a.o\0OK"
        self.assertEqual(self.mod.parse_ar(data), [("a.o", b"OK")])

    def test_name_outside_the_string_table_is_rejected(self):
        table = b"a_long_member_name.o/\n"
        head = b"!<arch>\n" + ar_header("//", str(len(table))) + table
        good = head + ar_header("/0", "2") + b"OK"
        self.assertEqual(
            self.mod.parse_ar(good), [("a_long_member_name.o", b"OK")]
        )
        with self.assertRaises(ValueError):
            self.mod.parse_ar(head + ar_header("/22", "2") + b"OK")

    def test_broken_nested_archive_is_rejected(self):
        nested = b"!<arch>\n" + ar_header("a.o", "999") + b"abcd"
        with tempfile.TemporaryDirectory() as out:
            with self.assertRaises(ValueError):
                self.mod.write_flat([("lib.a", nested)], Path(out), "m")

    def test_zero_size_member_is_kept(self):
        data = b"!<arch>\n" + ar_header("empty.o", "0")
        self.assertEqual(self.mod.parse_ar(data), [("empty.o", b"")])


if __name__ == "__main__":
    unittest.main()
