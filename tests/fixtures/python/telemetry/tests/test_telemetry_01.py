from telemetry.telemetry_01 import summarize as measured, render
import telemetry


def test_summary():
    assert measured(0) == 0


def test_render():
    assert render(0) == 'idle'
