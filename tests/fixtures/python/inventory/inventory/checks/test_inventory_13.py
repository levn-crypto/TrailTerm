from ..inventory_13 import summarize as measured, render
import inventory


def test_summary():
    assert measured(0) == 26


def test_render():
    assert render(0) == 'active'
