#!/usr/bin/env python3
"""Order of the calls in chk_parse.c, with a stand-in for the DLL.

A small windows.h maps the loader calls to dlopen, so this runs on Unix.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

WINDOWS_H = r"""
#include <dlfcn.h>
typedef void *HMODULE;
#define LoadLibraryA(path) dlopen(path, RTLD_NOW)
#define GetProcAddress(h, name) dlsym(h, name)
#define FreeLibrary(h) dlclose(h)
#define GetLastError() 0
"""

LIBRARY = r"""
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static void say(const char *what) { fprintf(stderr, "%s\n", what); }
void hs_init(int *argc, char ***argv) { say("hs_init"); }
#ifndef NO_EXIT
void hs_exit(void) { say("hs_exit"); }
#endif
void snapper_pandoc_hs_ready(void) { say("ready"); }
char *snapper_pandoc_parse(const char *f, const char *i, char **err) {
  say("parse");
  if (!strcmp(RESULT, "")) {
    *err = strdup("message");
    return NULL;
  }
  return strdup(RESULT);
}
void snapper_pandoc_free(char *ptr) { say("free"); free(ptr); }
__attribute__((destructor)) static void unload(void) { say("unload"); }
"""

CC = shutil.which("cc")


@unittest.skipIf(os.name == "nt" or CC is None, "needs a Unix C compiler")
class ChkParseTests(unittest.TestCase):
    def run_check(self, *defines: str) -> tuple[int, list[str]]:
        here = Path(__file__).parent
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            (work / "windows.h").write_text(WINDOWS_H)
            (work / "lib.c").write_text(LIBRARY)
            library = work / "stand-in.so"
            program = work / "chk_parse"
            subprocess.check_call(
                [CC, "-shared", "-fPIC", *defines, "-o", library, work / "lib.c"]
            )
            subprocess.check_call(
                [CC, "-I", work, "-o", program, here / "chk_parse.c", "-ldl"]
            )
            out = subprocess.run([program, library], capture_output=True, text=True)
        known = {"hs_init", "ready", "parse", "free", "hs_exit", "unload"}
        calls = [line for line in out.stderr.splitlines() if line in known]
        return out.returncode, calls

    def test_the_runtime_stops_before_the_library_goes(self):
        for result, code in (("Title", 0), ("", 3), ("other", 4)):
            with self.subTest(result=result):
                self.assertEqual(
                    self.run_check(f'-DRESULT="{result}"'),
                    (
                        code,
                        ["hs_init", "ready", "parse", "free", "hs_exit", "unload"],
                    ),
                )

    def test_a_library_that_cannot_be_stopped_is_not_started(self):
        self.assertEqual(
            self.run_check('-DRESULT="Title"', "-DNO_EXIT"), (1, ["unload"])
        )


if __name__ == "__main__":
    unittest.main()
