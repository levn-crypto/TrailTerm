from ..inventory_14 import summarize as measured, render
import inventory


def test_summary():
    assert measured(0) == 28


def test_render():
    assert render(0) == 'active'
