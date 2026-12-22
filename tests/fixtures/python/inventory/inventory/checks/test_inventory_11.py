from ..inventory_11 import summarize as measured, render
import inventory


def test_summary():
    assert measured(0) == 22


def test_render():
    assert render(0) == 'active'
