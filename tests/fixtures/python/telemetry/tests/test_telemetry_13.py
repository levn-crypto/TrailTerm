from telemetry.telemetry_13 import summarize as measured, render
import telemetry


def test_summary():
    assert measured(0) == 6


def test_render():
    assert render(0) == 'idle'
