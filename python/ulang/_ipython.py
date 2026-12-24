"""Optional IPython integration. Imported only by the extension hooks."""

from keyword import iskeyword
from unicodedata import normalize

from IPython.core.error import UsageError
from IPython.core.magic import Magics, cell_magic, magics_class, no_var_expand

from ._ulang import compile as compile_u


@magics_class
class UlangCellMagics(Magics):
    @cell_magic
    @no_var_expand
    def u(self, line, cell):
        """Compile a checked U cell with %%u model, then call model's exports."""
        # IPython normally expands both $names and {expressions} before
        # calling a magic. Disable that step and accept one literal name.
        literal = line.strip()
        name = normalize("NFKC", literal)  # Match Python's identifier lookup.
        if (
            not literal.isidentifier()
            or iskeyword(name)
            or name == "get_ipython"
            or (name.startswith("__") and name.endswith("__"))
        ):
            raise UsageError("Expected one Python name after %%u, for example %%u model")
        # Keep the header's line number. A synthetic filename resolves U
        # imports from the kernel working directory without writing the cell.
        filename = f"ipython-{self.shell.execution_count}-{name}.u"
        module = compile_u("\n" + cell, filename=filename)
        # Assign only after initialization. Other references to the old owner
        # remain valid. Returning None avoids retaining a module in Out[].
        self.shell.push({name: module})


def load(shell):
    manager = shell.magics_manager
    existing = manager.registry.get(UlangCellMagics.__name__)
    current = manager.magics["cell"].get("u")
    if isinstance(existing, UlangCellMagics) and current is existing.magics["cell"]["u"]:
        return
    if existing is not None or current is not None or "u" in manager.lazy_magics:
        raise UsageError("%%u is already registered. Unload its provider before loading ulang.")
    shell.register_magics(UlangCellMagics)


def unload(shell):
    manager = shell.magics_manager
    key = UlangCellMagics.__name__
    owner = manager.registry.get(key)
    if not isinstance(owner, UlangCellMagics):
        return
    # IPython has no unregister_magic counterpart. Remove only our exact
    # registration, even when another extension has since replaced %%u.
    cells = manager.magics["cell"]
    if cells.get("u") is owner.magics["cell"]["u"]:
        del cells["u"]
    del manager.registry[key]
    shell.configurables[:] = [item for item in shell.configurables if item is not owner]
