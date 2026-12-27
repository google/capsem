"""Fixture servers must not write into another test's captured stderr."""

import socket
import socketserver

import pytest


@pytest.mark.parametrize(("error", "reported"), [(BrokenPipeError(), False), (ConnectionResetError(), False), (ValueError("bug"), True)])
def test_only_a_real_handler_error_is_printed(error, reported, capfd):
    server = object.__new__(socketserver.BaseServer)
    with socket.socket() as request:
        try:
            raise error
        except type(error):
            server.handle_error(request, "client")
    assert bool(capfd.readouterr().err) is reported
