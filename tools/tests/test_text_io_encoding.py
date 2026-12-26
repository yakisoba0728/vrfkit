"""Every text-mode file read or write in tools/ and tools/tests names its encoding.

Without `encoding=`, Python decodes with the locale's code page (cp949 on a Korean
Windows host), and CI cannot see it: every job sets PYTHONUTF8=1. So this reads the source.

Checks cover Path.read_text/write_text, builtin/io open, os.fdopen, Path.open and
text-mode temporary files, codecs and compressed streams. Other module
openers such as tarfile.open have different signatures and are skipped.
Text-mode subprocess calls decode a child's output with the locale too, so each must name
`encoding=` and an explicit `errors=`. The same applies to TextIOWrapper,
which decodes file-backed child output.
"""
import unittest

from source_checks import scan_file, undecided_subprocess_text, unencoded_text_io
from support import TOOLS


#: (folder, scanner, a file its glob must find, floor on the calls it checks). The tests
#: run the tools as children and read their output, so they are held to the same rule.
SCANS = [
    (TOOLS, unencoded_text_io, "extract_healing_observations.py", 50),
    (TOOLS, undecided_subprocess_text, "verify_build_corpus.py", 5),
    (TOOLS / "tests", unencoded_text_io, "test_check_ascii.py", 100),
    (TOOLS / "tests", undecided_subprocess_text, "test_check_ascii.py", 10),
]


class TextIoEncodingTests(unittest.TestCase):
    def test_every_text_mode_call_names_its_encoding(self):
        for folder, scanner, sentinel, floor in SCANS:
            with self.subTest(folder=folder.name, scanner=scanner.__name__):
                paths = sorted(folder.glob("*.py"))
                # A glob that found nothing would pass vacuously.
                self.assertIn(sentinel, {path.name for path in paths})
                flagged, checked = [], 0
                for path in paths:
                    lines, count = scan_file(path)[scanner]
                    flagged += [f"{path.name}:{line}" for line in lines]
                    checked += count
                self.assertGreater(checked, floor)
                self.assertEqual(flagged, [], "text-mode I/O without encoding= (and, for a "
                                 "subprocess, errors=) decodes with the locale")

    def test_the_subprocess_scanner_flags_each_undecided_shape(self):
        cases = {
            "import subprocess\nsubprocess.run(c, text=True)": 1,
            "import subprocess\nsubprocess.run(c, universal_newlines=True)": 1,
            "import subprocess\nsubprocess.check_output(c, text=flag)": 1,
            "import subprocess\nsubprocess.run(c, text=True, encoding='utf-8')": 1,
            "import subprocess\nsubprocess.run(c, text=True, encoding=None, errors='strict')": 1,
            "import subprocess\nsubprocess.run(c, text=True, encoding='utf-8', errors=None)": 1,
            "import subprocess\nsubprocess.run(c, errors='replace')": 1,
            "import subprocess as sp\nsp.Popen(c, text=True)": 1,
            "from subprocess import check_output\ncheck_output(c, text=True)": 1,
            "import subprocess\nsubprocess.run(c, encoding=None)": 0,
            "import subprocess\nsubprocess.run(c, errors=None)": 0,
            "import subprocess\nsubprocess.run(c, encoding=None, errors=None)": 0,
            "import subprocess\nsubprocess.run(c, text=True, encoding=None)": 1,
            "import subprocess\nsubprocess.run(c, text=True, errors=None)": 1,
            "import subprocess\nsubprocess.run(c, text=True, encoding=None, errors=None)": 1,
            "import subprocess\nsubprocess.run(c, text=False, encoding=None)": 0,
            "import subprocess\nsubprocess.run(c, text=True, encoding='utf-8', errors='strict')": 0,
            "import subprocess\nsubprocess.run(c, encoding='utf-8', errors='strict')": 0,
            "import subprocess\nsubprocess.run(c, capture_output=True)": 0,
            "import io\nio.TextIOWrapper(stream)": 1,
            "from io import TextIOWrapper as reader\nreader(stream, encoding='utf-8')": 1,
            "import io\nio.TextIOWrapper(stream, encoding='utf-8', errors='strict')": 0,
            "import subprocess\nsubprocess.run(c, text=False)": 0,
            "runner.run(suite, text=True)": 0,
            "from ｓｕｂｐｒｏｃｅｓｓ import check_output as ｃｏ\nｃｏ(c, text=True)": 1,
        }
        for source, expected in cases.items():
            with self.subTest(source=source):
                flagged, _ = undecided_subprocess_text(source)
                self.assertEqual(len(flagged), expected)

    def test_the_scanner_flags_each_unencoded_shape(self):
        cases = {
            "p.read_text()": 1,
            "p.write_text(s)": 1,
            "open(name)": 1,
            "open(name, 'w')": 1,
            "p.open()": 1,
            "p.open(mode='a')": 1,
            "os.fdopen(fd, 'w')": 1,
            "io.open(name, 'r')": 1,
            "import io as i\ni.open(name)": 1,
            "import tempfile\ntempfile.SpooledTemporaryFile(mode='w+')": 1,
            "import tempfile\ntempfile.SpooledTemporaryFile()": 0,
            "from tempfile import NamedTemporaryFile as tmp\ntmp('w')": 1,
            "from io import open as o\no(name)": 1,
            "from os import fdopen as fd\nfd(fd_, 'w')": 1,
            "open(name, encoding=None)": 1,
            "p.read_text(encoding=None)": 1,
            "os.fdopen(fd, 'w', encoding=None)": 1,
            "p.read_text(encoding='utf-8')": 0,
            "p.write_text(s, encoding='utf-8', newline='\\n')": 0,
            "open(name, 'rb')": 0,
            "import io as i\ni.open(name, 'rb')": 0,
            "from io import open as o\no(name, encoding='utf-8')": 0,
            "p.open('xb')": 0,
            "os.fdopen(fd, 'w', encoding=e)": 0,
            "import tarfile\ntarfile.open(fileobj=f)": 0,
            "opened = 1\nopen(name)": 1,
            "import tempfile as ｔ\nｔ.ＳｐｏｏｌｅｄＴｅｍｐｏｒａｒｙＦｉｌｅ(mode='w')": 1,
        }
        for source, expected in cases.items():
            with self.subTest(source=source):
                flagged, _ = unencoded_text_io(source)
                self.assertEqual(len(flagged), expected)
