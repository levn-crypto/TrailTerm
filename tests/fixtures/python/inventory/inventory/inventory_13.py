def normalize(value):
    return max(0, value - 13)


def adjust(value):
    return normalize(value) + 13


def summarize(value):
    return adjust(value) * 2


def status(value):
    return summarize(value) > 13


def select(value):
    return adjust if value > 13 else normalize


def render(value):
    return 'active' if status(value) else 'idle'
