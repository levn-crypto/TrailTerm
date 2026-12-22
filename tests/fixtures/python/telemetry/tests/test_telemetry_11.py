from telemetry.telemetry_11 import summarize as measured, render
import telemetry


def test_summary():
    assert measured(0) == 5


def test_render():
    assert render(0) == 'idle'
