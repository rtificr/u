"""Call U source from CPython.

Load only trusted code. Keep the returned module open while using its
functions, objects and iterators. Use a context manager for prompt cleanup.
"""

from ._ulang import CompileError, Module, RuntimeError, __version__, as_function, compile, load
from ._worker import WorkerFunction

__all__ = [
    "CompileError", "Module", "RuntimeError", "WorkerFunction", "__version__",
    "as_function", "compile", "imports", "load",
]


def imports(sources):
    """Temporarily enable exact top-level imports of trusted .u files.

    Normal Python importers have priority. Keep the imported module alive
    when using its exports. Access its U owner through module.__ulang__.
    """
    from ._imports import mapped

    return mapped(sources)


def load_ipython_extension(ipython):
    """Install the %%u cell magic in the calling IPython shell."""
    from ._ipython import load

    load(ipython)


def unload_ipython_extension(ipython):
    """Remove the %%u magic while leaving existing module owners alone."""
    from ._ipython import unload

    unload(ipython)
