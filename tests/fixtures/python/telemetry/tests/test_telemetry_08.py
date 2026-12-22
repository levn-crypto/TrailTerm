from telemetry.telemetry_08 import summarize as measured, render
import telemetry


def test_summary():
    assert measured(0) == 4


def test_render():
    assert render(0) == 'idle'
