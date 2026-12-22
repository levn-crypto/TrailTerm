def normalize(value):
    return max(0, value - 14)


def adjust(value):
    return normalize(value) + 14


def summarize(value):
    return adjust(value) * 2


def status(value):
    return summarize(value) > 14


def select(value):
    return adjust if value > 14 else normalize


def render(value):
    return 'active' if status(value) else 'idle'
