def normalize(value):
    return max(0, value - 10)


def adjust(value):
    return normalize(value) + 10


def summarize(value):
    return adjust(value) * 2


def status(value):
    return summarize(value) > 10


def select(value):
    return adjust if value > 10 else normalize


def render(value):
    return 'active' if status(value) else 'idle'
