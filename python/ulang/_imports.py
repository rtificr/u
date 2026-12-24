"""Opt-in, exact-name Python imports of trusted U source files."""

from collections.abc import Mapping
from contextlib import contextmanager
from importlib.util import spec_from_file_location
from keyword import iskeyword
from pathlib import Path
import sys
from threading import RLock, get_ident
from types import ModuleType
from unicodedata import normalize
from weakref import WeakValueDictionary

from ._ulang import load


def _special(name):
    return name.startswith("__") and name.endswith("__")


class _Imported(ModuleType):
    """Expose live U exports while keeping Python's import metadata intact."""

    def __getattr__(self, name):
        owner = vars(self).get("__ulang__")
        if owner is not None and not _special(name):
            try:
                return owner[name]
            except KeyError:
                pass
        raise AttributeError(f"module {self.__name__!r} has no attribute {name!r}")

    @property
    def __all__(self):
        return tuple(
            name for name in self.__ulang__.exports()
            if not _special(name) and not iskeyword(name)
        )

    def __dir__(self):
        names = set(vars(self))
        owner = vars(self).get("__ulang__")
        if owner is not None and not owner.closed:
            names.add("__all__")
            names.update(name for name in owner.exports() if not _special(name))
        return sorted(names)

    def __setattr__(self, name, value):
        if name == "__ulang__" or not _special(name):
            raise AttributeError("U module bindings are read-only in Python")
        super().__setattr__(name, value)

    def __delattr__(self, name):
        if name == "__ulang__":
            raise AttributeError("close the U owner with module.__ulang__.close()")
        super().__delattr__(name)


class _Loader:
    def __init__(self, name, path):
        self.name = name
        self.path = path
        self.thread = get_ident()
        self.active = True
        # Removing and re-importing a name may produce multiple live proxies.
        # The loader must neither pin them nor confuse them with replacements.
        self.modules = WeakValueDictionary()

    def owns(self, module):
        return module is not None and self.modules.get(id(module)) is module

    def create_module(self, spec):
        module = _Imported(spec.name)
        self.modules[id(module)] = module
        return module

    def exec_module(self, module):
        if not self.active or get_ident() != self.thread:
            raise ImportError("import U modules on the thread owning the active imports context")
        if not self.owns(module) or sys.modules.get(self.name) is not module:
            raise ImportError(f"unrelated import target for {self.name!r}")
        # load checks and initializes the whole graph. A failed reload leaves
        # the previous live owner untouched. Retained owners may outlive us.
        owner = load(self.path)
        vars(module)["__ulang__"] = owner


class _Finder:
    def __init__(self, sources):
        if not isinstance(sources, Mapping):
            raise TypeError("expected a mapping of Python names to .u paths")
        self.loaders = {}
        for name, path in sources.items():
            if (
                not isinstance(name, str)
                or not name.isidentifier()
                or iskeyword(name)
                or name == "__debug__"
                or normalize("NFKC", name) != name
            ):
                raise ValueError(f"expected one exact top-level Python name, got {name!r}")
            path = Path(path)
            if path.suffix != ".u":
                raise ValueError(f"expected a .u source file for {name!r}")
            # Anchor relative paths on entry. Open only the file explicitly
            # mapped to a requested name, after ordinary finders decline it.
            self.loaders[name] = _Loader(name, path.absolute())

    def find_spec(self, fullname, path=None, target=None):
        if path is not None:
            return None
        loader = self.loaders.get(fullname)
        if loader is None or not loader.active:
            return None
        if target is not None and not loader.owns(target):
            return None
        return spec_from_file_location(fullname, loader.path, loader=loader)

    def remove_from(self, hooks):
        for index, hook in enumerate(hooks):
            if hook is self:
                del hooks[index]
                break


_registration = RLock()


@contextmanager
def mapped(sources):
    finder = _Finder(sources)
    with _registration:
        for name in finder.loaders:
            if name in sys.modules:
                raise ImportError(f"{name!r} is already in sys.modules", name=name)
            if any(type(hook) is _Finder and name in hook.loaders for hook in sys.meta_path):
                raise ImportError(f"{name!r} is already mapped by ulang.imports", name=name)
        hooks = sys.meta_path
        hooks.append(finder)
    try:
        yield
    finally:
        with _registration:
            finder.remove_from(hooks)
            if sys.meta_path is not hooks:
                finder.remove_from(sys.meta_path)
            for name, loader in finder.loaders.items():
                loader.active = False
                if loader.owns(sys.modules.get(name)):
                    del sys.modules[name]
