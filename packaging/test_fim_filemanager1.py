"""Unit tests for the pure parts of fim-filemanager1 (URI validation, target
selection, binary resolution). Run: python3 -m unittest discover -s packaging -p 'test_*.py'
"""
import importlib.machinery
import importlib.util
import os
import stat
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
_loader = importlib.machinery.SourceFileLoader("fim_filemanager1", os.path.join(HERE, "fim-filemanager1"))
_spec = importlib.util.spec_from_loader("fim_filemanager1", _loader)
fm = importlib.util.module_from_spec(_spec)
_loader.exec_module(fm)


def make_exec(path):
    with open(path, "w") as f:
        f.write("#!/bin/sh\nexit 0\n")
    os.chmod(path, 0o755)
    return path


class ValidateUri(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = os.path.realpath(self.tmp.name)
        os.mkdir(os.path.join(self.root, "a b"))
        self.file = os.path.join(self.root, "f.txt")
        open(self.file, "w").close()

    def tearDown(self):
        self.tmp.cleanup()

    def test_plain_directory(self):
        self.assertEqual(fm.validate_uri("file://" + self.root), self.root)

    def test_percent_decoding(self):
        self.assertEqual(fm.validate_uri("file://" + self.root + "/a%20b"), os.path.join(self.root, "a b"))

    def test_localhost_and_empty_authority(self):
        self.assertEqual(fm.validate_uri("file://localhost" + self.root), self.root)
        self.assertEqual(fm.validate_uri("FILE://LOCALHOST" + self.root), self.root)

    def test_regular_file_is_accepted(self):
        self.assertEqual(fm.validate_uri("file://" + self.file), self.file)

    def test_non_local_authority_rejected(self):
        for uri in ("file://evil.example" + self.root, "file://user@host" + self.root,
                    "file://127.0.0.1" + self.root, "file://localhost.evil" + self.root):
            with self.assertRaises(fm.InvalidUri, msg=uri):
                fm.validate_uri(uri)

    def test_other_schemes_rejected(self):
        for uri in ("http://example.com/", "sftp://host/tmp", "/tmp", "file:/tmp", "file:tmp",
                    "javascript:alert(1)", "trash:///"):
            with self.assertRaises(fm.InvalidUri, msg=uri):
                fm.validate_uri(uri)

    def test_control_characters_rejected(self):
        for uri in ("file://" + self.root + "/a\nb", "file://" + self.root + "%0A",
                    "file://" + self.root + "%00", "file://" + self.root + "/\x1b[31m",
                    "file://" + self.root + "%1b", "file://" + self.root + "%C2%85"):
            with self.assertRaises(fm.InvalidUri, msg=repr(uri)):
                fm.validate_uri(uri)

    def test_bad_utf8_rejected(self):
        with self.assertRaises(fm.InvalidUri):
            fm.validate_uri("file://" + self.root + "/%ff%fe")

    def test_query_and_fragment_rejected(self):
        for suffix in ("?x=1", "#frag"):
            with self.assertRaises(fm.InvalidUri):
                fm.validate_uri("file://" + self.root + suffix)

    def test_relative_and_dot_paths(self):
        with self.assertRaises(fm.InvalidUri):
            fm.validate_uri("file://relative/path")
        with self.assertRaises(fm.InvalidUri):
            fm.validate_uri("file://")

    def test_dotdot_is_resolved(self):
        self.assertEqual(fm.validate_uri("file://" + self.root + "/a%20b/.."), self.root)

    def test_nonexistent_rejected(self):
        with self.assertRaises(fm.InvalidUri):
            fm.validate_uri("file://" + self.root + "/missing")

    def test_fifo_rejected(self):
        fifo = os.path.join(self.root, "pipe")
        os.mkfifo(fifo)
        with self.assertRaises(fm.InvalidUri):
            fm.validate_uri("file://" + fifo)

    def test_length_limit(self):
        with self.assertRaises(fm.InvalidUri):
            fm.validate_uri("file://" + self.root + "/" + "a" * fm.MAX_URI_LEN)
        with self.assertRaises(fm.InvalidUri):
            fm.validate_uri("")

    def test_non_string_rejected(self):
        for bad in (None, 5, b"file:///tmp"):
            with self.assertRaises(fm.InvalidUri):
                fm.validate_uri(bad)

    def test_symlink_is_resolved(self):
        link = os.path.join(self.root, "link")
        os.symlink(os.path.join(self.root, "a b"), link)
        self.assertEqual(fm.validate_uri("file://" + link), os.path.join(self.root, "a b"))

    def test_uri_count_limit(self):
        uri = "file://" + self.root
        self.assertEqual(len(fm.validate_uris([uri] * fm.MAX_URIS)), fm.MAX_URIS)
        with self.assertRaises(fm.InvalidUri):
            fm.validate_uris([uri] * (fm.MAX_URIS + 1))

    def test_one_bad_uri_rejects_the_request(self):
        with self.assertRaises(fm.InvalidUri):
            fm.validate_uris(["file://" + self.root, "http://x/"])


class Targets(unittest.TestCase):
    def test_folders_only_maps_files_to_parent_and_dedupes(self):
        with tempfile.TemporaryDirectory() as d:
            d = os.path.realpath(d)
            f1, f2 = os.path.join(d, "a"), os.path.join(d, "b")
            open(f1, "w").close()
            open(f2, "w").close()
            self.assertEqual(fm.launch_targets([f1, f2, d], folders_only=True), [d])
            self.assertEqual(fm.launch_targets([f1, f2, d], folders_only=False), [f1, f2, d])


class Resolution(unittest.TestCase):
    def test_terminal_override_must_be_absolute_and_executable(self):
        with tempfile.TemporaryDirectory() as d:
            ok = make_exec(os.path.join(d, "term"))
            self.assertEqual(fm.resolve_terminal_exec({"FIM_TERMINAL_EXEC": ok}), ok)
            self.assertIsNone(fm.resolve_terminal_exec({"FIM_TERMINAL_EXEC": "term"}))
            self.assertIsNone(fm.resolve_terminal_exec({"FIM_TERMINAL_EXEC": os.path.join(d, "missing")}))
            plain = os.path.join(d, "plain")
            open(plain, "w").close()
            os.chmod(plain, stat.S_IRUSR | stat.S_IWUSR)
            self.assertIsNone(fm.resolve_terminal_exec({"FIM_TERMINAL_EXEC": plain}))

    def test_fim_override(self):
        with tempfile.TemporaryDirectory() as d:
            ok = make_exec(os.path.join(d, "fim"))
            self.assertEqual(fm.resolve_fim({"FIM_BIN": ok}), ok)
            self.assertIsNone(fm.resolve_fim({"FIM_BIN": "fim"}))


class Requests(unittest.TestCase):
    def test_argv_is_a_list_of_absolute_binaries_and_the_path(self):
        with tempfile.TemporaryDirectory() as d:
            d = os.path.realpath(d)
            term, fim = make_exec(os.path.join(d, "term")), make_exec(os.path.join(d, "fim"))
            sub = os.path.join(d, "sub; touch pwned")
            os.mkdir(sub)
            calls = []
            env = {"FIM_TERMINAL_EXEC": term, "FIM_BIN": fim}
            started = fm.handle_request("ShowFolders", ["file://" + d + "/sub%3B%20touch%20pwned"],
                                        spawn=calls.append, env=env)
            self.assertEqual(started, [[term, fim, sub]])
            self.assertEqual(calls, started)
            self.assertFalse(os.path.exists(os.path.join(d, "pwned")))

    def test_invalid_request_spawns_nothing(self):
        calls = []
        with self.assertRaises(fm.InvalidUri):
            fm.handle_request("ShowItems", ["http://x/"], spawn=calls.append, env={})
        self.assertEqual(calls, [])

    def test_missing_terminal_is_an_error(self):
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaises(RuntimeError):
                fm.handle_request("ShowFolders", ["file://" + d], spawn=lambda a: None,
                                  env={"FIM_TERMINAL_EXEC": "relative"})


if __name__ == "__main__":
    unittest.main()
