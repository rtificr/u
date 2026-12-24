"""A small third-party-style module using only the Python standard library."""

from statistics import fmean


class Readings:
    def __init__(self, values):
        self._values = tuple(values)

    @property
    def count(self):
        return len(self._values)

    def mean(self):
        return fmean(self._values)

    def __getitem__(self, index):
        return self._values[index]

    def __iter__(self):
        return iter(self._values)


def transform(values, /, fn_value, *, scale=1.0):
    return Readings(fn_value(x) * scale for x in values)
