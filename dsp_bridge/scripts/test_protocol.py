import json
import unittest
import zlib

from fake_dsp import FakeDsp, encode_integer, frame, take_integer

SCHEMA = {
    "commands": {"get_clock": 40, "get_config": 59},
    "responses": {"clock clock=%u": 71, "config is_config=%c crc=%u move_count=%hu is_shutdown=%c": 72},
    "config": {"CLOCK_FREQ": 180000000},
}


class ProtocolTests(unittest.TestCase):
    def make_dsp(self, **kwargs):
        return FakeDsp(zlib.compress(json.dumps(SCHEMA).encode()), **kwargs)

    def test_signed_and_unsigned_integer_boundaries(self):
        for value in (-2147483648, -4097, -33, -32, -1, 0, 95, 96, 12288, 0xFFFFFFFF):
            with self.subTest(value=value):
                encoded = encode_integer(value)
                self.assertEqual(take_integer(encoded, 0), (value, len(encoded)))

    def test_packed_frame_and_wrap(self):
        dsp = self.make_dsp()
        dsp.next_seq = 15
        request = frame(15, bytes((40, 59)))
        self.assertEqual(list(dsp.feed(request[:3])), [])
        first, second, ack = list(dsp.feed(request[3:]))
        self.assertEqual(first[1:3], bytes((0x10, 71)))
        self.assertEqual(second[1:3], bytes((0x10, 72)))
        self.assertEqual(ack, frame(0))
        self.assertEqual(list(dsp.feed(request)), [frame(0)])

    def test_crc_error_resync_and_retry(self):
        dsp = self.make_dsp(drop_first=True)
        request = frame(0, bytes((40,)))
        broken = bytes((0,)) + request[1:]
        self.assertEqual(list(dsp.feed(broken)), [frame(0)])
        self.assertEqual(list(dsp.feed(request)), [])
        self.assertEqual(list(dsp.feed(request))[-1], frame(1))

    def test_unsupported_command_is_not_acknowledged(self):
        dsp = self.make_dsp()
        with self.assertRaisesRegex(ValueError, "unknown command"):
            list(dsp.feed(frame(0, bytes((0x7F,)))))

    def test_minimal_profile_checks_configuration_arguments(self):
        dsp = self.make_dsp(minimal_config=True)
        with self.assertRaisesRegex(ValueError, "zero OIDs"):
            dsp.dispatch("allocate_oids", [1])
        dsp.dispatch("allocate_oids", [0])
        with self.assertRaisesRegex(ValueError, "configuration CRC"):
            dsp.dispatch("finalize_config", [0])
        dsp.dispatch("finalize_config", [zlib.crc32(b"allocate_oids count=0")])
        self.assertEqual(dsp.crc, 0xE9337794)


if __name__ == "__main__":
    unittest.main()
