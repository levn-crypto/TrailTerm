from telemetry.telemetry_03 import summarize as measured, render
import telemetry


def test_summary():
    assert measured(0) == 1


def test_render():
    assert render(0) == 'idle'
