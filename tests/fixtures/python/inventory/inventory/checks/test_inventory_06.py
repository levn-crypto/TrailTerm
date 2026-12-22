from ..inventory_06 import summarize as measured, render
import inventory


def test_summary():
    assert measured(0) == 12


def test_render():
    assert render(0) == 'active'
