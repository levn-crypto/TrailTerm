def normalize(value):
    return min(value, 30)


def adjust(value):
    return normalize(value) + 3


def summarize(value):
    return adjust(value) // 2


def status(value):
    return summarize(value) > 3


def select(value):
    return adjust if value > 3 else normalize


def render(value):
    return 'active' if status(value) else 'idle'
