"""Pass trusted U functions to worker threads and spawned processes."""

from os import getpid
from pathlib import Path
from threading import local

from ._ulang import RuntimeError, load


class WorkerFunction:
    """Load one independent U module per calling thread and worker instance.

    Only the absolute source path and the public export name travel through
    pickle. Each worker must have the same trusted source and dependencies
    available. Use the spawn start method for process workers.
    """

    __slots__ = ("_path", "_export", "_pid", "_local")
    __module__ = "ulang"

    def __init__(self, path, export):
        path = Path(path)
        if path.suffix != ".u":
            raise ValueError("expected a .u source file")
        if not isinstance(export, str):
            raise TypeError("expected a public U export name")
        if not export.isascii() or not export.isidentifier():
            raise ValueError(f"expected a public U export name, got {export!r}")
        self._path = path.absolute()
        self._export = export
        self._pid = getpid()
        self._local = local()

    @property
    def path(self):
        return self._path

    @property
    def export(self):
        return self._export

    def __repr__(self):
        return f"ulang.WorkerFunction({str(self.path)!r}, {self.export!r})"

    def __reduce__(self):
        # Never pickle a live interpreter, a callback, or mutable U globals.
        return type(self), (str(self.path), self.export)

    def _state(self):
        if self._pid != getpid():
            raise RuntimeError("a U worker cannot be inherited by fork. Use spawn")
        return self._local

    def _function(self, owner):
        function = owner[self.export]
        if not callable(function):
            raise TypeError(f"U export {self.export!r} in {self.path} is not callable")
        return function

    def __call__(self, /, *args, **kwargs):
        state = self._state()
        owner = getattr(state, "owner", None)
        active = getattr(state, "active", False)
        if owner is None and active:
            raise RuntimeError("recursive U worker initialization")
        state.active = True
        try:
            if owner is None:
                owner = load(self.path)
                try:
                    function = self._function(owner)
                except BaseException:
                    owner.close()
                    raise
                state.owner = owner
            else:
                # A public U binding can change between calls.
                function = self._function(owner)
            return function(*args, **kwargs)
        finally:
            state.active = active

    def reset(self):
        """Close the calling thread's module. Its next call loads the file again."""
        state = self._state()
        if getattr(state, "active", False):
            raise RuntimeError("cannot reset a U worker during a call")
        owner = getattr(state, "owner", None)
        if owner is not None:
            del state.owner
            state.active = True
            try:
                owner.close()
            finally:
                state.active = False
