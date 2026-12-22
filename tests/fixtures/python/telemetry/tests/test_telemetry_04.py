from telemetry.telemetry_04 import summarize as measured, render
import telemetry


def test_summary():
    assert measured(0) == 2


def test_render():
    assert render(0) == 'idle'
