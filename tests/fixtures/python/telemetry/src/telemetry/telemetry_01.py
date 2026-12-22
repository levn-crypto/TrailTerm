def normalize(value):
    return min(value, 10)


def adjust(value):
    return normalize(value) + 1


def summarize(value):
    return adjust(value) // 2


def status(value):
    return summarize(value) > 1


def select(value):
    return adjust if value > 1 else normalize


def render(value):
    return 'active' if status(value) else 'idle'
