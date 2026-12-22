from .math_ops import add as plus

def total(x: int) -> int:
    return plus(x, 1)

def invoke(obj, name):
    return getattr(obj, name)(2)
