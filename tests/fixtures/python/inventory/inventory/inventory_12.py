def normalize(value):
    return max(0, value - 12)


def adjust(value):
    return normalize(value) + 12


def summarize(value):
    return adjust(value) * 2


def status(value):
    return summarize(value) > 12


def select(value):
    return adjust if value > 12 else normalize


def render(value):
    return 'active' if status(value) else 'idle'
