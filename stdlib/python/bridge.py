"""Generic helpers for the U / CPython boundary. No package-specific imports."""

from builtins import (
    bytes, dict, getattr as get, isinstance, iter, list, next, repr, set,
    setattr as set_attr, slice, tuple, type, Ellipsis,
)
from importlib import import_module
from operator import getitem as item, setitem as set_item, matmul


def run_async(awaitable):
    import asyncio
    return asyncio.run(awaitable)


def with_context(manager, body):
    """Pass the manager's entered value to a U callable and always exit."""
    with manager as value:
        return body(value)


# Keep a normal Python caller frame (some libraries inspect their caller).
# Common positional calls need neither an argument tuple nor a keyword dict.
def _call0(function):
    return function()


def _call1(function, a):
    return function(a)


def _call2(function, a, b):
    return function(a, b)


def _call3(function, a, b, c):
    return function(a, b, c)


def invoke(function, args, kwargs):
    """Expand arbitrary arguments, including names reserved in U syntax."""
    return function(*args, **kwargs)


def try_call(function, /, *args, **kwargs):
    """Keep the exception object for callers that want to handle a failure."""
    try:
        return True, function(*args, **kwargs)
    except Exception as error:
        return False, error


def invoke_raw(function, args, kwargs):
    """Expand a sequence and a mapping, preserving the original result."""
    return keep(function(*args, **kwargs))


def try_call_raw(function, /, *args, **kwargs):
    """Return a status and the original result or exception without copying it."""
    try:
        return True, keep(function(*args, **kwargs))
    except Exception as error:
        return False, error


def callback_raw(function, /):
    """Deliver even exact Python lists and dictionaries to U by identity."""
    from functools import wraps

    @wraps(function)
    def wrapped(*args, **kwargs):
        return function(*(keep(arg) for arg in args),
                        **{key: keep(value) for key, value in kwargs.items()})

    return wrapped


def iter_raw(values, /):
    """Retain each value lazily without converting the entire stream."""
    return (keep(value) for value in values)


def _managed(manager, retain):
    # Delegate special-method lookup, suppression and exception state to
    # the interpreter. The Rust scope keeps the generator alive until exit.
    from contextlib import contextmanager

    @contextmanager
    def scope():
        with manager as value:
            yield keep(value) if retain else value

    return scope()


def context_raw(manager, /):
    """Retain the original Python object supplied by __enter__."""
    return _managed(manager, True)


def _enter_manager(manager):
    context = _managed(manager, False)
    return context.__enter__(), context.__exit__


def slice_range(start, stop, step):
    return slice(start, stop, step)


# Preserve an ordinary Python caller frame. Libraries may inspect their
# caller's locals, e.g. to distinguish assignment from chained access.
def _set_item(obj, index, replacement):
    obj[index] = replacement


def _set_attr(obj, name, replacement):
    setattr(obj, name, replacement)


def _get_item(obj, index):
    return obj[index]


def _get_attr(obj, name):
    return getattr(obj, name)


def _signature(params, returns):
    """Describe a U callback without evaluating its defaults or annotations."""
    from inspect import Parameter, Signature
    from keyword import iskeyword

    types = {"int": int, "float": float, "bool": bool, "str": str,
             "()": None, "any": Parameter.empty, None: Parameter.empty}
    annotation = types.get(returns, returns)
    used = {name for name, *_ in params if name}
    result = []
    for i, (name, label, optional, kind_name) in enumerate(params):
        kind = getattr(Parameter, kind_name)
        if not name:
            # A positional-only function contract may omit names.
            name = f"arg{i}"
            while name in used:
                name = "_" + name
            used.add(name)
        if not name.isidentifier() or (iskeyword(name) and kind != Parameter.POSITIONAL_ONLY):
            # Python cannot describe this exact keyword as a parameter.
            # Keep the actual spelling available through **mapping.
            return Signature([
                Parameter("args", Parameter.VAR_POSITIONAL),
                Parameter("kwargs", Parameter.VAR_KEYWORD),
            ], return_annotation=annotation)
        result.append(Parameter(name, kind, annotation=types.get(label, label),
                                default=Ellipsis if optional else Parameter.empty))
    return Signature(result, return_annotation=annotation)


def _annotations(signature):
    """Report exactly the names and annotations exposed by inspect.signature."""
    from inspect import Parameter, Signature

    annotations = {
        name: param.annotation for name, param in signature.parameters.items()
        if param.annotation is not Parameter.empty
    }
    if signature.return_annotation is not Signature.empty:
        annotations["return"] = signature.return_annotation
    return annotations


def _select_inputs(signature, inputs, bind):
    """Plan a fixed call without evaluating any defaults or coercing values."""
    from collections.abc import Mapping
    from inspect import Parameter

    if inputs is None:
        raise TypeError("as_function bind requires explicit inputs")
    if not isinstance(inputs, (list, tuple)):
        raise TypeError("as_function inputs must be a list or tuple of parameter names")
    inputs = tuple(inputs)
    if any(type(key) is not str for key in inputs):
        raise TypeError("as_function input names must be strings")
    selected = set(inputs)
    if len(selected) != len(inputs):
        raise ValueError("as_function inputs contain a duplicate name")
    params = signature.parameters
    if any(p.kind in (Parameter.VAR_POSITIONAL, Parameter.VAR_KEYWORD) for p in params.values()):
        raise ValueError("as_function inputs do not support variadic signatures")
    if not selected.issubset(params):
        raise ValueError("as_function inputs contain an unknown parameter")
    if tuple(key for key in params if key in selected) != inputs:
        raise ValueError("as_function inputs must follow declaration order")

    fixed = {}
    if bind is not None:
        if not isinstance(bind, Mapping):
            raise TypeError("as_function bind must be a mapping")
        for key in bind:
            if type(key) is not str:
                raise TypeError("as_function bind names must be strings")
            if key not in params:
                raise ValueError("as_function bind contains an unknown parameter")
            if key in selected:
                raise ValueError(f"as_function cannot select and bind {key!r}")
            if key in fixed:
                raise ValueError("as_function bind contains a duplicate name")
            fixed[key] = bind[key]

    visible = []
    positional = []
    keywords = []
    skipped = False
    for key, p in params.items():
        if key in selected:
            visible.append(p.replace(default=Parameter.empty))
        elif key not in fixed:
            if p.default is Parameter.empty:
                raise ValueError(f"as_function must select or bind required parameter {key!r}")
            skipped = True
            continue
        if skipped and p.kind is Parameter.POSITIONAL_ONLY:
            raise ValueError(f"as_function cannot skip a positional-only default before {key!r}")
        if skipped or p.kind is Parameter.KEYWORD_ONLY:
            keywords.append(key)
        else:
            positional.append(key)
    return signature.replace(parameters=visible), fixed, positional, keywords


def as_function(callback, /, *, inputs=None, bind=None):
    """Make an ordinary Python function with the parameters of a U callable.

    Some tools inspect the code object itself. Setting __signature__ alone
    cannot give them the right argument names, and __wrapped__ makes them
    unwrap back to the opaque callback. Only argument bindings are generated.
    With inputs, expose only the selected required slots. Other parameters
    take values from bind or use their original defaults at each call.
    """
    import ast
    import inspect
    from keyword import iskeyword

    if not callable(callback):
        raise TypeError("as_function expects a callable")
    sig = inspect.signature(callback)
    params = sig.parameters
    parameter = inspect.Parameter
    for p in params.values():
        # Even a positional-only synthetic name must be safe in a definition.
        if (type(p.name) is not str or not p.name.isidentifier()
                or iskeyword(p.name) or p.name == "__debug__"):
            raise ValueError("as_function needs Python parameter names")
    selected = inputs is not None or bind is not None
    fixed = {}
    if selected:
        sig, fixed, call_args, call_kwargs = _select_inputs(sig, inputs, bind)
        params = sig.parameters
    positional = []
    keywords = []
    vararg = kwarg = None
    posonly = 0
    for p in params.values():
        if p.kind is parameter.VAR_POSITIONAL:
            vararg = p.name
        elif p.kind is parameter.VAR_KEYWORD:
            kwarg = p.name
        elif p.kind is parameter.KEYWORD_ONLY:
            keywords.append(p.name)
        else:
            positional.append(p.name)
            posonly += p.kind is parameter.POSITIONAL_ONLY

    def name(label):
        return ast.Name(id=label, ctx=ast.Load())

    target = "_u_target"
    while target in params:
        target += "_"
    constants = "_u_bound"
    while constants in params:
        constants += "_"

    def argument(key):
        if key in fixed:
            return ast.Subscript(value=name(constants), slice=ast.Constant(value=key), ctx=ast.Load())
        return name(key)

    missing = object()
    optional = {p.name for p in params.values() if p.default is not parameter.empty}

    def dispatch(*args, **kwargs):
        # A later argument can be present when a preceding one was omitted.
        # Forward it by name so U can still evaluate the missing default.
        for key in keywords:
            if kwargs[key] is missing:
                del kwargs[key]
        for i, key in enumerate(positional):
            if args[i] is missing:
                for j in range(i + 1, len(positional)):
                    if args[j] is not missing:
                        kwargs[positional[j]] = args[j]
                args = args[:i]
                break
        return callback(*args, **kwargs)

    # Construct a single forwarding call from AST nodes. Never parse a name,
    # annotation, default value or user-provided string as Python source.
    fields = [ast.arg(arg=key) for key in positional]
    arguments = ast.arguments(
        posonlyargs=fields[:posonly], args=fields[posonly:],
        vararg=ast.arg(arg=vararg) if vararg else None,
        kwonlyargs=[ast.arg(arg=key) for key in keywords],
        kw_defaults=[name("_missing") if key in optional else None for key in keywords],
        kwarg=ast.arg(arg=kwarg) if kwarg else None,
        defaults=[name("_missing") for key in positional if key in optional],
    )
    if not selected:
        call_args, call_kwargs = positional, keywords
    values = [argument(key) for key in call_args]
    options = [ast.keyword(arg=key, value=argument(key)) for key in call_kwargs]
    if vararg:
        values.append(ast.Starred(value=name(vararg), ctx=ast.Load()))
    if kwarg:
        options.append(ast.keyword(arg=None, value=name(kwarg)))
    call = ast.Call(func=name(target), args=values, keywords=options)
    definition = ast.FunctionDef(name="_forward", args=arguments, body=[ast.Return(value=call)],
                                 decorator_list=[], type_params=[])
    tree = ast.fix_missing_locations(ast.Module(body=[definition], type_ignores=[]))
    code = compile(tree, "<U callback>", "exec", dont_inherit=True)
    namespace = {"__builtins__": {}, target: dispatch if optional else callback, "_missing": missing}
    if fixed:
        namespace[constants] = fixed
    local = {}
    exec(code, namespace, local)
    fn = local["_forward"]
    fn.__name__ = getattr(callback, "__name__", type(callback).__name__)
    fn.__qualname__ = getattr(callback, "__qualname__", fn.__name__)
    fn.__doc__ = getattr(callback, "__doc__", None)
    fn.__module__ = getattr(callback, "__module__", None)
    fn.__signature__ = sig
    fn.__annotations__ = _annotations(sig)
    return fn


def _bound_method(name, callback):
    # A Python function is a descriptor. When read on an instance it binds
    # that instance as the first positional argument of the U callback.
    def method(*args, **kwargs):
        return callback(*args, **kwargs)

    method.__wrapped__ = callback
    method.__name__ = name
    return method


def subclass(name, base, methods):
    """Create a Python subclass whose methods are ordinary U callables."""
    from types import new_class

    def populate(namespace):
        namespace["__module__"] = "__main__"
        for key, callback in methods.items():
            if not callable(callback):
                raise TypeError(f"{key} must be callable")
            method = _bound_method(key, callback)
            method.__qualname__ = f"{name}.{key}"
            namespace[key] = method

    bases = tuple(base) if isinstance(base, (tuple, list)) else (base,)
    return new_class(name, bases, exec_body=populate)


def try_next(iterator):
    """Return (available, value), distinguishing a yielded None from the end."""
    try:
        return True, next(iterator)
    except StopIteration:
        return False, None


def get_or(value, name, fallback):
    return getattr(value, name, fallback)


def convert(value):
    """Request ordinary U conversion of a previously retained Python handle."""
    return value


# Python looks up special methods on the type. Keep the actual bound
# methods on the U side so direct calls, signatures and exceptions work
# exactly as for any other U method. No descriptor captures a U owner.
class _Operation:
    __slots__ = ("name",)

    def __init__(self, name):
        self.name = name

    def __get__(self, instance, owner=None):
        if instance is None:
            return self
        return _owner_of(instance)._ulang_special(self.name)

    def __call__(self, instance, /, *args, **kwargs):
        return self.__get__(instance)(*args, **kwargs)


# Structural slots have finitely many combinations. User declarations can
# be loaded repeatedly in long-lived Python sessions. Cache their types
# weakly, with an independent identity for each declaring class. Python
# then applies its normal reflected-operation and __hash__ rules.
from weakref import WeakKeyDictionary as _WeakKeys, WeakValueDictionary as _WeakValues

_protocol_types = {}
_declared_types = _WeakValues()
_sequence_mappings = _WeakKeys()


def _protocol_type(base, slots):
    key = (base, slots)
    *methods, sequence, watch = slots
    if key not in _protocol_types:
        namespace = {"__slots__": (), "__module__": "ulang"}
        for name, enabled in zip(("call", "len", "getitem", "setitem", "iter"), methods):
            if enabled:
                namespace[f"__{name}__"] = getattr(base, f"_ulang_{name}")
        _, sized, readable, _, iterable = methods
        if readable and not iterable and not hasattr(base, "__iter__"):
            # A mapping need not accept consecutive integer keys.
            if sequence:
                namespace["__iter__"] = _checked_iter if watch else base._ulang_iter
            else:
                namespace["__iter__"] = None
        if watch:
            namespace["__reversed__"] = _checked_reversed
        elif sized and readable and not sequence:
            # reversed() uses a separate fallback from iter().
            namespace["__reversed__"] = None
        cls = type(base.__name__, (base,), namespace)
        _protocol_types[key] = cls
        if watch:
            _sequence_mappings[cls] = _protocol_type(base, (*methods, False, False))
    return _protocol_types[key]


class _View:
    """Give live U handles Python class semantics without pinning their types.

    Keep the native extension handle in a slot. A reload can define fresh
    classes indefinitely, so only plain Python types should participate in
    the weak cache for per-declaration methods.
    """
    __slots__ = ("_ulang_owner", "__weakref__")
    __module__ = "ulang"

    def __new__(cls, *args, **kwargs):
        raise TypeError("use the original U constructor")

    def __getattr__(self, name):
        return getattr(_owner_of(self), name)

    def __setattr__(self, name, value):
        setattr(_owner_of(self), name, value)

    def __dir__(self):
        return dir(_owner_of(self))

    def __repr__(self):
        return repr(_owner_of(self))

    def __bool__(self):
        return bool(_owner_of(self))

    def __reduce_ex__(self, protocol):
        raise TypeError("a live U object cannot be pickled")


# Save the bridge slot independently of attribute lookup. A U field with
# this name must remain readable, and Python code should not see a second
# wrapper for the same value in dir(view) or view._ulang_owner.
_view_owner = _View._ulang_owner
del _View._ulang_owner
_owner_of = _view_owner.__get__


def _view_iter(self):
    owner = _owner_of(self)
    cursor = iter(owner)
    return self if cursor is owner else cursor


def _view_reversed(self):
    return reversed(_owner_of(self))


class _NativeSlot(_Operation):
    __slots__ = ()

    def __get__(self, instance, owner=None):
        if instance is None:
            return self
        return getattr(_owner_of(instance), self.name)


def _view_type(layers, sequence, watch):
    cls = _View
    explicit_reverse = False
    for identity, names, shape in layers:
        callable_, sized, read, write, iterable, iterator = shape
        explicit_reverse |= "__reversed__" in names
        indexed = sized and read and sequence
        key = (cls, identity, tuple(names), shape, indexed, indexed and watch)
        child = _declared_types.get(key)
        if child is None:
            namespace = {"__slots__": (), "__module__": "ulang"}
            for name, enabled in (("__call__", callable_), ("__len__", sized),
                                  ("__getitem__", read), ("__setitem__", write),
                                  ("__next__", iterator)):
                if enabled:
                    namespace[name] = _NativeSlot(name)
            if iterator or iterable or indexed:
                namespace["__iter__"] = _view_iter
            elif read:
                namespace["__iter__"] = None
            if sized and read and not explicit_reverse:
                namespace["__reversed__"] = _view_reversed if indexed else None
            for name in names:
                namespace[name] = _Operation(name)
            child = type("UObject", (cls,), namespace)
            _declared_types[key] = child
        cls = child
    if watch and cls not in _sequence_mappings:
        _sequence_mappings[cls] = _view_type(layers, False, False)
    return cls


def _with_operations(owner, layers, sequence, watch):
    view = object.__new__(_view_type(layers, sequence, watch))
    _view_owner.__set__(view, owner)
    return view


def _restrict_sequence(obj):
    # Only switch between bridge-created classes with the same base and
    # empty slots. Leave other instances and Python subclasses alone.
    mapping = _sequence_mappings.get(type(obj))
    if mapping is not None:
        if isinstance(obj, _View):
            _restrict_sequence(_owner_of(obj))
        object.__setattr__(obj, "__class__", mapping)


def _checked_positions(obj, positions):
    for index in positions:
        # An iterator can outlive its original key contract.
        obj._ulang_check_sequence()
        yield obj[index]


def _checked_iter(obj):
    obj._ulang_check_sequence()
    return _checked_positions(obj, range(len(obj)))


def _checked_reversed(obj):
    obj._ulang_check_sequence()
    return _checked_positions(obj, reversed(range(len(obj))))


def _sequence_iter(obj, size):
    for index in range(size):
        yield obj[index]
