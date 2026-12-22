class Base:
    def label(self):
        return "base"


class Item(Base):
    def label(self):
        return "item"


def Code():
    return "upper"


def code():
    def nested():
        return Item().label()

    return nested()


def duplicate():
    return 1


def duplicate():
    return 2


def dynamic(obj, name):
    return getattr(obj, name)()
