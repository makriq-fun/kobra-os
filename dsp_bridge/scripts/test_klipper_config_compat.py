import tempfile
import unittest
from pathlib import Path
from textwrap import dedent

from klipper_config_compat import FACTORY, MODERN, REVISION, _QUERY, adapt


class ConfigCompatibilityTests(unittest.TestCase):
    def test_selects_an_exact_schema_in_the_reviewed_query(self):
        class MCU:
            response = MODERN

            def check_valid_response(self, response):
                return response == self.response

            def lookup_query_command(self, command, response):
                if command != "get_config" or response != self.response:
                    raise ValueError("unrecognized schema")
                return response

        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory)
            (tree / "klippy").mkdir()
            mcu = tree / "klippy/mcu.py"
            mcu.write_text(_QUERY)
            with self.assertRaisesRegex(ValueError, "reviewed only"):
                adapt(tree, "unknown")
            adapt(tree, REVISION)
            query = compile(dedent(mcu.read_text()), str(mcu), "exec")
            with self.assertRaisesRegex(ValueError, "exactly once"):
                adapt(tree, REVISION)

        class Helper:
            _mcu = MCU()

        helper = Helper()
        env = {"self": helper}
        for schema in (MODERN, FACTORY):
            helper._mcu.response = schema
            exec(query, env)
            self.assertEqual(env["get_config_cmd"], schema)
        helper._mcu.response = "config unknown=%c"
        with self.assertRaisesRegex(ValueError, "unrecognized schema"):
            exec(query, env)
