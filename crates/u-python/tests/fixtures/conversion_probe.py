"""Independent Python conversion protocols and observable hook failures."""


class Probe:
    def __init__(self, visit):
        self.visit = visit
        self.error = LookupError("absolute value failed")
        self.fail = False

    def __int__(self):
        self.visit("int")
        return 12

    def __index__(self):
        self.visit("index")
        return 16

    def __float__(self):
        self.visit("float")
        return 0.25

    def __str__(self):
        self.visit("str")
        return "pretty"

    def __repr__(self):
        return "debug"

    def __format__(self, spec):
        return "formatted"

    def __bool__(self):
        self.visit("bool")
        return False

    def __abs__(self):
        self.visit("abs")
        if self.fail:
            raise self.error
        return self
