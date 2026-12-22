from telemetry.telemetry_12 import summarize as measured, render
import telemetry


def test_summary():
    assert measured(0) == 6


def test_render():
    assert render(0) == 'idle'
