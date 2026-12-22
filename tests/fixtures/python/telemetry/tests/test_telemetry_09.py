from telemetry.telemetry_09 import summarize as measured, render
import telemetry


def test_summary():
    assert measured(0) == 4


def test_render():
    assert render(0) == 'idle'
