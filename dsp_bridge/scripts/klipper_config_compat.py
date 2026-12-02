"""Adapt the config query in the reviewed modern Klipper host."""

REVISION = "e6c3e65fd583f2759f60dbec20a559e45d08fbd3"
MODERN = "config is_config=%c crc=%u is_shutdown=%c move_count=%hu"
FACTORY = "config is_config=%c crc=%u move_count=%hu is_shutdown=%c"

_QUERY = f'''        get_config_cmd = self._mcu.lookup_query_command(
            "get_config",
            "{MODERN}")
'''
_NEGOTIATED_QUERY = f'''        config_response = "{MODERN}"
        if not self._mcu.check_valid_response(config_response):
            config_response = "{FACTORY}"
        get_config_cmd = self._mcu.lookup_query_command(
            "get_config", config_response)
'''


def adapt(tree, revision):
    """Select the legacy layout only if the modern schema is absent."""
    if revision != REVISION:
        raise ValueError(f"config adapter was reviewed only for {REVISION}")
    mcu = tree / "klippy/mcu.py"
    original = mcu.read_bytes()
    if original.count(_QUERY.encode()) != 1:
        raise ValueError("the reviewed Klipper config query was not found exactly once")
    mcu.write_bytes(original.replace(_QUERY.encode(), _NEGOTIATED_QUERY.encode()))
