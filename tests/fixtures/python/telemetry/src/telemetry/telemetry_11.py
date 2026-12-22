def normalize(value):
    return min(value, 110)


def adjust(value):
    return normalize(value) + 11


def summarize(value):
    return adjust(value) // 2


def status(value):
    return summarize(value) > 11


def select(value):
    return adjust if value > 11 else normalize


def render(value):
    return 'active' if status(value) else 'idle'
