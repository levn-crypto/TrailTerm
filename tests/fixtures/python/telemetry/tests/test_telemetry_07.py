from telemetry.telemetry_07 import summarize as measured, render
import telemetry


def test_summary():
    assert measured(0) == 3


def test_render():
    assert render(0) == 'idle'
