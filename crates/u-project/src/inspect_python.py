"""Collect metadata in a trusted, short-lived interpreter.

Only this process imports user code. Preserve a dedicated response descriptor
before importing any packages, including native ones that print to fd 1.
"""
import os
import sys

response = os.fdopen(os.dup(1), "wb")
os.dup2(2, 1)

import ast
import collections.abc
import functools
import importlib
import inspect
import json
import re
import tokenize
import types
import typing

# Python 3.14 delays annotation expressions. Request source strings rather
# than invoking expression evaluators while describing a trusted import.
if sys.version_info >= (3, 14):
    import annotationlib
    ANNOTATIONS = {"format": annotationlib.Format.STRING}
    SIGNATURE = {"annotation_format": annotationlib.Format.STRING}
else:
    ANNOTATIONS = SIGNATURE = {}

MAX_ITEMS = 8192
MAX_MEMBERS = 24576
MAX_BYTES = 22 * 1024 * 1024
MAX_OVERLOADS = 12
COMPARISONS = {"__eq__", "__ne__", "__lt__", "__le__", "__gt__", "__ge__"}
PROTOCOLS = COMPARISONS | {
    "__init__", "__call__", "__getitem__", "__iter__", "__next__",
    "__contains__", "__len__", "__neg__", "__pos__", "__invert__", "__enter__", "__exit__",
}
for operation in ("add", "sub", "mul", "matmul", "truediv", "floordiv", "mod",
                  "pow", "and", "or", "xor", "lshift", "rshift"):
    PROTOCOLS.update((f"__{operation}__", f"__r{operation}__"))
FUNCTIONS = (ast.FunctionDef, ast.AsyncFunctionDef)
TYPING_FORMS = ((typing.Callable, "typing.Callable"),
                (collections.abc.Callable, "collections.abc.Callable"),
                (typing.List, "typing.List"), (typing.Tuple, "typing.Tuple"),
                (typing.Dict, "typing.Dict"), (typing.Self, "typing.Self"),
                (typing.Any, "typing.Any"),
                (typing.Literal, "typing.Literal"), (typing.Annotated, "typing.Annotated"))
TYPING_FORMS += tuple((getattr(typing, name), "typing." + name)
                      for name in ("Required", "NotRequired", "ReadOnly") if hasattr(typing, name))
GENERIC_TYPES = (typing.TypeVar, typing.TypeVarTuple, typing.ParamSpec)


def public(name):
    return isinstance(name, str) and name.isascii() and name.isidentifier() and not name.startswith("_")


def annotation(value):
    if value is inspect.Signature.empty:
        return ""
    try:
        text = value if isinstance(value, str) else inspect.formatannotation(value)
        return text.strip("'\"").lstrip("~")[:512]
    except Exception:
        return ""


def annotations(value):
    try:
        return inspect.get_annotations(value, eval_str=False, **ANNOTATIONS)
    except Exception:
        return {}


def spelling(node):
    return ast.unparse(node).strip("'\"")[:512] if node is not None else ""


def declared_name(node):
    if isinstance(node, (*FUNCTIONS, ast.ClassDef)):
        return node.name
    if isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
        return node.target.id


def scope_bindings(body, classes=None, siblings=False):
    """Map unambiguous top-level imports to paths and all other writes to None."""
    names = {}

    def bind(name, target=None):
        if target and len(target) > 512:
            target = None
        if name:
            if classes is not None:
                classes.discard(name)
            names[name] = target if names.get(name, target) == target else None

    pending = [(node, True) for node in body]
    while pending:
        node, direct = pending.pop()
        if isinstance(node, (ast.Import, ast.ImportFrom)):
            for alias in node.names:
                if isinstance(node, ast.Import):
                    name = alias.asname or alias.name.partition(".")[0]
                    target = alias.name if alias.asname else name
                else:
                    name = alias.asname or alias.name
                    target = None
                    if (node.module and node.module != "__future__" and node.level <= 1
                            and len(node.module) + len(alias.name) <= 511):
                        target = "." * node.level + f"{node.module}.{alias.name}"
                    elif siblings and node.level == 1 and not node.module:
                        target = "." + alias.name
                bind(name, target if direct else None)
            continue
        if isinstance(node, (*FUNCTIONS, ast.ClassDef)):
            unique = direct and node.name not in names
            bind(node.name)
            if classes is not None and unique and isinstance(node, ast.ClassDef):
                classes.add(node.name)
            continue
        if isinstance(node, ast.Lambda):
            continue
        if isinstance(node, ast.Name) and isinstance(node.ctx, (ast.Store, ast.Del)):
            bind(node.id)
        elif (classes is not None and isinstance(node, ast.Attribute)
              and isinstance(node.ctx, (ast.Store, ast.Del))
              and node.attr in ("dataclass", "field", "KW_ONLY", "InitVar", "ClassVar",
                                "NamedTuple", "TypedDict", "Generic", "Required", "NotRequired",
                                "ReadOnly", "Annotated", "final")
              and isinstance(node.value, ast.Name)):
            bind(node.value.id)
        elif isinstance(node, (ast.ExceptHandler, ast.MatchAs, ast.MatchStar)):
            bind(node.name)
        elif isinstance(node, ast.MatchMapping):
            bind(node.rest)
        pending.extend((child, False) for child in ast.iter_child_nodes(node))
    return names


def primitive_imports(bindings):
    """Recognize aliases in native stubs by identity, never by spelling."""
    aliases = {}
    if "*" not in bindings:
        for alias, path in bindings.items():
            if not path or path.startswith("."):
                continue
            module, dot, name = path.rpartition(".")
            source = sys.modules.get(module)
            if not dot or type(source) is not types.ModuleType:
                continue
            namespace = vars(source)
            if type(namespace.get("__name__")) is not str or namespace["__name__"] != module:
                continue
            target = namespace.get(name)
            for primitive in (bool, int, float, str, bytes, complex):
                if target is primitive and alias != primitive.__name__:
                    aliases[alias] = primitive.__name__
    return aliases


def typing_marker(expr, bindings, marker):
    if isinstance(expr, ast.Name):
        return bindings.get(expr.id) in ("typing." + marker, "typing_extensions." + marker)
    return (isinstance(expr, ast.Attribute) and expr.attr == marker
            and isinstance(expr.value, ast.Name)
            and bindings.get(expr.value.id) in ("typing", "typing_extensions"))


def typing_stars(body):
    """An explicit type-checking import can describe a native export table."""
    candidates = []
    for node in body:
        if isinstance(node, ast.If):
            for child in node.body:
                if (isinstance(child, ast.ImportFrom) and child.module and child.level <= 1
                        and len(child.names) == 1 and child.names[0].name == "*"):
                    candidates.append((node.test, "." * child.level + child.module))
                    if len(candidates) > 8:
                        return ()
    if not candidates:
        return ()
    bindings = scope_bindings(body)
    return [path for test, path in candidates if typing_marker(test, bindings, "TYPE_CHECKING")]


# Keep a source index for location, overload and forwarding queries. A stub
# may declare an overload set at module level as well as in a class. Index
# the list, not just the last definition. Bound how much AST we retain.
source_budget = 20_000_000


class SourceIndex(dict):
    def __init__(self):
        super().__init__()
        self.relative = []
        self.reexports = {}
        self.imports = {}
        self.bindings = {}
        self.classes = set()
        self.class_scope = {}
        self.primitives = {}
        self.stars = ()


@functools.lru_cache(maxsize=256)
def source_index(path, required=False, declarations=False):
    global source_budget
    nodes = SourceIndex()
    if not path or not path.endswith((".py", ".pyi")):
        return nodes
    try:
        size = os.stat(path).st_size
        if size > min(source_budget, 2_000_000) or not os.path.isfile(path):
            if required:
                raise ValueError("declaration file unavailable or exceeds the source budget")
            return nodes
        source_budget -= size
        with tokenize.open(path) as stream:
            body = ast.parse(stream.read()).body
        if not declarations and os.path.basename(path) == "__init__.py":
            nodes.stars = typing_stars(body)
        if declarations or path.endswith(".pyi"):
            names = scope_bindings(body, nodes.classes, siblings=required)
            if not declarations:
                nodes.primitives = primitive_imports(names)
            nodes.bindings = names
            # A wildcard may have rebound any visible name. In that case
            # preserve the spelling and skip qualification.
            if "*" not in names:
                for name, target in names.items():
                    if target and target.startswith("."):
                        nodes.reexports[name] = target
                    elif target and name != target:
                        nodes.imports[name] = target
        for node in body:
            name = declared_name(node)
            if name:
                nodes.setdefault(name, []).append(node)
            elif isinstance(node, ast.Assign):
                for target in node.targets:
                    if isinstance(target, ast.Name):
                        nodes[target.id] = [node]
            elif isinstance(node, getattr(ast, "TypeAlias", ())):
                nodes[node.name.id] = [node]
            elif isinstance(node, ast.ImportFrom):
                for imported in node.names:
                    visible = imported.asname or imported.name
                    if path.endswith(".pyi"):
                        nodes[(None, visible)] = (node.module, imported.name)
                    if required and node.level == 1:
                        nodes.relative.append((node.module, imported.name, visible,
                                               imported.asname is not None))
            if isinstance(node, ast.ClassDef):
                if declarations or nodes.primitives:
                    local = set(scope_bindings(node.body))
                    local.update(stub_generics([node], nodes.imports))
                for inner in node.body:
                    name = declared_name(inner)
                    if name:
                        nodes.setdefault((node.name, name), []).append(inner)
                        if declarations or nodes.primitives:
                            nodes.class_scope[inner] = local
    except Exception:
        if required:
            raise
    return nodes


def module_file(module):
    path = getattr(module, "__file__", None)
    return os.path.abspath(path) if isinstance(path, str) else None


@functools.lru_cache(maxsize=512)
def stub_file(path):
    """Adjacent .pyi files often describe extension modules."""
    if path:
        root = os.path.join(os.path.dirname(path), os.path.basename(path).split(".")[0])
        for stub in (root + ".pyi", os.path.join(root, "__init__.pyi")):
            if os.path.isfile(stub):
                return stub


@functools.lru_cache(maxsize=1024)
def class_stub(path, name):
    """A stub's mixin classes need not exist in the runtime MRO."""
    return class_nodes(source_index(path), name)


def class_nodes(nodes, name):
    members = {}
    pending = [name]
    seen = set()
    while pending and len(seen) < 24:
        cls = pending.pop(0)
        if cls in seen:
            continue
        seen.add(cls)
        for node in nodes.get(cls, ()):
            if isinstance(node, ast.ClassDef):
                for base in node.bases:
                    base = base.value if isinstance(base, ast.Subscript) else base
                    if isinstance(base, ast.Name):
                        pending.append(base.id)
                for child in node.body:
                    key = declared_name(child)
                    if key is not None:
                        members.setdefault(key, nodes.get((cls, key), ()))
    return members


def location(value):
    if inspect.ismodule(value):
        path = module_file(value)
        if path and path.endswith((".py", ".pyi")):
            return path, 0
    if inspect.isfunction(value) or inspect.ismethod(value):
        code = getattr(inspect.unwrap(value), "__code__", value.__code__)
        if code.co_filename.endswith((".py", ".pyi")) and os.path.isfile(code.co_filename):
            return os.path.abspath(code.co_filename), max(0, code.co_firstlineno - 1)
    if inspect.isclass(value):
        path = module_file(sys.modules.get(value.__module__))
        nodes = source_index(path).get(value.__name__, ())
        for node in reversed(nodes):
            if isinstance(node, ast.ClassDef):
                return path, node.lineno - 1
        # Some packages reset a re-exported class's __module__ to the public
        # namespace. Only accept a method's source if it contains that class.
        seen = {path}
        for attr in vars(value).values():
            if not inspect.isfunction(attr):
                continue
            if not attr.__qualname__.startswith(value.__qualname__ + "."):
                continue
            candidate = attr.__code__.co_filename
            if candidate in seen or len(seen) >= 5:
                continue
            seen.add(candidate)
            for node in source_index(candidate).get(value.__name__, ()):
                if isinstance(node, ast.ClassDef):
                    return os.path.abspath(candidate), node.lineno - 1
    return None, 0


def function_source(function):
    code = getattr(function, "__code__", None)
    if code is None:
        return None
    parts = function.__qualname__.split(".")
    key = parts[0] if len(parts) == 1 else tuple(parts)
    for node in source_index(code.co_filename).get(key, ()):
        first = node.decorator_list[0] if getattr(node, "decorator_list", None) else node
        if isinstance(node, FUNCTIONS) and first.lineno <= code.co_firstlineno <= node.lineno:
            return node


def coroutine_definition(node):
    """An async generator returns an iterator directly. Its yields are local."""
    if not isinstance(node, ast.AsyncFunctionDef):
        return False
    pending = list(node.body)
    while pending:
        part = pending.pop()
        if isinstance(part, (ast.Yield, ast.YieldFrom)):
            return False
        if not isinstance(part, (*FUNCTIONS, ast.ClassDef, ast.Lambda)):
            pending.extend(ast.iter_child_nodes(part))
    return True


def ast_signature(node, bound, resolve=None):
    """Read signatures as syntax. Never execute expressions in stubs or docs."""
    args = node.args
    labels = []
    parts = []

    def add(arg, kind, default=None, prefix=""):
        typ = spelling(arg.annotation)
        label = prefix + arg.arg + (": " + typ if typ else "")
        p = {"name": arg.arg, "kind": kind}
        if typ:
            p["annotation"] = resolve(arg.annotation) if resolve else typ
        if default is not None:
            p["optional"] = True
            label += "=" + ast.unparse(default)[:96]
        p["label"] = label[:256]
        labels.append(p)
        parts.append(p["label"])

    pos = args.posonlyargs + args.args
    defaults = [None] * (len(pos) - len(args.defaults)) + args.defaults
    for i, (arg, default) in enumerate(zip(pos, defaults)):
        if i == 0 and bound:
            continue
        add(arg, "POSITIONAL_ONLY" if i < len(args.posonlyargs) else "POSITIONAL_OR_KEYWORD", default)
        if i + 1 == len(args.posonlyargs):
            parts.append("/")
    if args.vararg:
        add(args.vararg, "VAR_POSITIONAL", prefix="*")
    elif args.kwonlyargs:
        parts.append("*")
    for arg, default in zip(args.kwonlyargs, args.kw_defaults):
        add(arg, "KEYWORD_ONLY", default)
    if args.kwarg:
        add(args.kwarg, "VAR_KEYWORD", prefix="**")
    returns = spelling(node.returns)
    sig = "(" + ", ".join(parts) + ")" + (" -> " + returns if returns else "")
    result = call_shape(sig, labels, resolve(node.returns) if resolve else returns, known=True)
    if coroutine_definition(node):
        # The displayed annotation describes the awaited result.
        result["async"] = True
    return result


def call_shape(signature, parameters, returns, known=False):
    result = {"signature": signature[:2048], "parameters": parameters[:128]}
    if len(parameters) > 128:
        result["parameters_truncated"] = True
    elif known and len(signature) <= 2048:
        result["signature_known"] = True
    if returns:
        result["returns"] = returns[:512]
    return result



TUPLE_PROTOCOLS = {"__iter__", "__getitem__", "__len__"}


def tuple_result(text, doc=False, slot=False):
    """Recognize a bounded tuple type without evaluating type expressions."""
    if not text or len(text) > 512:
        return None
    try:
        value = ast.parse(text, mode="eval").body
    except (SyntaxError, ValueError, RecursionError):
        return None
    if slot:
        # Metadata on an Annotated field can be arbitrary syntax. Only its
        # first argument contributes a type to the fixed position.
        for _ in range(8):
            if (not isinstance(value, ast.Subscript)
                    or spelling(value.value) not in ("typing.Annotated", "typing_extensions.Annotated")
                    or not isinstance(value.slice, ast.Tuple) or len(value.slice.elts) < 2):
                break
            value = value.slice.elts[0]
        fields = [value]
    elif doc and isinstance(value, ast.Tuple) and text.startswith("(") and text.endswith(")"):
        fields = value.elts
    elif (isinstance(value, ast.Subscript) and isinstance(value.value, (ast.Name, ast.Attribute))
          and spelling(value.value) in ("tuple", "builtins.tuple", "Tuple", "typing.Tuple",
                                        "typing_extensions.Tuple")):
        fields = value.slice.elts if isinstance(value.slice, ast.Tuple) else [value.slice]
    else:
        return None
    if not fields or len(fields) > 32:
        return None
    # An explicit Tuple[T, ...] in a docstring remains a useful sequence
    # hint. It cannot prove the number of slots in a tuple subclass.
    variadic = (doc and isinstance(value, ast.Subscript) and len(fields) == 2
                and isinstance(fields[-1], ast.Constant) and fields[-1].value is Ellipsis)
    for i, part in enumerate(ast.walk(value)):
        if variadic and part is fields[-1]:
            continue
        if i >= 64:
            return None
        if slot and (isinstance(part, (ast.BinOp, ast.BitOr)) or
                     isinstance(part, ast.Constant) and part.value is None):
            continue
        if not isinstance(part, (ast.Name, ast.Attribute, ast.Subscript, ast.Tuple, ast.List, ast.Load)):
            return None
        if (isinstance(part, (ast.Attribute, ast.Subscript))
                and not isinstance(part.value, (ast.Name, ast.Attribute))):
            return None
        if isinstance(part, ast.Name) and part.id == "Unpack":
            return None
        if isinstance(part, ast.Attribute) and part.attr == "Unpack":
            return None
    if slot and isinstance(value, (ast.Name, ast.Attribute, ast.Subscript, ast.BinOp)):
        return spelling(value)
    typed = fields[:-1] if variadic else fields
    if not all(isinstance(field, (ast.Name, ast.Attribute, ast.Subscript)) for field in typed):
        return None
    if variadic:
        return text
    result = "tuple[" + ", ".join(map(spelling, fields)) + "]"
    return result if len(result) <= 512 else None


def doc_signature(doc, bound, name=None):
    """Read a native text signature without executing its defaults."""
    first = doc.strip().split("\n\n", 1)[0].replace("\n", " ")[:2048]
    match = re.match(r"^([\w.]+)?(\(.*?\))\s*(?:->\s*(.+?))?(?:$|\s*[-–] )", first)
    if not match:
        return call_shape("", [], "")
    target, signature, result = match.groups(default="")
    # Some extension docs insert a redundant star after *args or write
    # <no value> for an opaque default. Neither is valid Python syntax.
    syntax = re.sub(r"(\*\w+),\s*\*,", r"\1,", signature)
    syntax = re.sub(r"=\s*<[^>]+>", "=...", syntax)
    try:
        tree = ast.parse("def f" + syntax + ": pass")
        if len(tree.body) != 1 or not isinstance(tree.body[0], ast.FunctionDef):
            raise ValueError()
        node = tree.body[0]
        pos = node.args.posonlyargs + node.args.args
        strip = bound and pos and pos[0].arg in ("self", "cls")
        parsed = ast_signature(node, strip)
        signature = parsed["signature"]
        params = parsed["parameters"]
        valid = True
    except (SyntaxError, ValueError, RecursionError):
        # Preserve the actual signature for display. Guessing argument kinds
        # from tokens here would also leak invalid signatures into .ui files.
        params = []
        valid = False
    display = signature + (" -> " + result if result else "")
    if result.startswith(("(", "tuple[", "Tuple[", "typing.Tuple[", "typing_extensions.Tuple[",
                          "builtins.tuple[")):
        # An explicit single signature can help the editor unpack a result.
        # Prose, conflicting overloads and variadic shapes supply no arity.
        hint = None
        if (valid and len(first) < 2048 and doc.count("->") == 1
                and (not name or not target or target.split(".")[-1] == name)):
            hint = tuple_result(result, doc=True)
        shape = call_shape(display, params, hint)
        if hint:
            shape["return_hint_only"] = True
        return shape
    return call_shape(display, params, result)


def expand_annotation(node, lookup, scope=None):
    """Qualify type references with a bounded walk shared by both inspection modes."""
    budget = 64

    def expand(value, env, depth, scope, nested=False):
        nonlocal budget
        if budget <= 0 or depth >= 10:
            return "Any"
        budget -= 1

        def child(field):
            return expand(field, env, depth + 1, scope, nested)

        # A quoted forward reference can itself contain type arguments.
        # Parse only bounded syntax. Calls and other expressions stay opaque.
        if isinstance(value, ast.Constant) and type(value.value) is str and len(value.value) <= 512:
            try:
                return child(ast.parse(value.value, mode="eval").body)
            except (SyntaxError, ValueError, RecursionError):
                return spelling(value)
        if isinstance(value, ast.BinOp) and isinstance(value.op, ast.BitOr):
            return (child(value.left) + " | " + child(value.right))[:512]
        if isinstance(value, ast.List):  # Callable[[A, B], Result]
            if len(value.elts) > 32:
                return "Any"
            return ("[" + ", ".join(map(child, value.elts)) + "]")[:512]
        sub = isinstance(value, ast.Subscript)
        head = value.value if sub else value
        if not isinstance(head, (ast.Name, ast.Attribute)):
            return spelling(value)
        name = spelling(head)
        root = name.partition(".")[0]
        path, alias = (name, None) if root in env else lookup(name, scope, nested)
        qualifier = path.rsplit(".", 1)[-1]
        args = []
        if sub:
            fields = value.slice.elts if isinstance(value.slice, ast.Tuple) else [value.slice]
            if len(fields) > 32:
                return "Any"
            if qualifier == "Literal":
                literal = spelling(value)
                return (path + literal[len(name):])[:512]
            if not fields:
                # The empty tuple is itself the argument in tuple[()].
                args = ["()"]
            elif qualifier == "Annotated":
                args = [child(fields[0]), *(ast.unparse(field)[:512] for field in fields[1:])]
            else:
                args = list(map(child, fields))
        if alias:
            body, params, origin = alias
            if body is not None and len(params) == len(args):
                return expand(body, dict(zip(params, args)), depth + 1, origin or scope, True)
        result = env.get(name, path)
        if args:
            result += "[" + ", ".join(args) + "]"
        return result[:512]

    return expand(node, {}, 0, scope)


def class_path(target, alias, exported):
    """Require class identity for hints, reject stale paths in declarations."""
    if not exported or not issubclass(type(target), type):
        return None
    # Bypass metaclass properties, including custom __module__ descriptors.
    module = type.__dict__["__module__"].__get__(target)
    name = type.__dict__["__qualname__"].__get__(target)
    if type(module) is not str or type(name) is not str or len(module) + len(name) > 511:
        return None
    owner = sys.modules.get(module)
    if alias is None:
        # An extension may expose classes from a dynamic namespace. A
        # different class bound at this exact path disproves the identity.
        if type(owner) is types.ModuleType and vars(owner).get(name, target) is not target:
            return None
    elif (not name.isidentifier() or type(owner) is not types.ModuleType
          or vars(owner).get(name) is not target):
        return None
    elif name == alias and module in (exported, "typing", "typing_extensions", "builtins"):
        return name
    return module + "." + name


def live_annotation(owner, value, exported):
    """Resolve direct type aliases in the defining module's globals.

    Preserve the original display signature. Only references to an existing
    class or an exact typing form qualify. Never import, evaluate a forward
    reference, or invoke a module's lazy attribute hooks to find the target.
    """
    text = annotation(value)
    if type(value) is not str:
        return text
    path, bracket, rest = text.partition("[")
    if issubclass(type(owner), type):
        origin = type.__dict__["__module__"].__get__(owner)
        module = sys.modules.get(origin) if type(origin) is str else None
        if type(module) is not types.ModuleType:
            return text
        scope = vars(module)
        params = vars(owner).get("__parameters__", ())
    else:
        if type(owner) is types.MethodType:
            owner = owner.__func__
        # inspect.signature follows transparent decorators. Their wrappers
        # can live in a different module with conflicting global names.
        for _ in range(8):
            if type(owner) is not types.FunctionType or "__signature__" in vars(owner):
                return text
            original = vars(owner).get("__wrapped__")
            if original is None:
                break
            owner = original
        else:
            return text
        scope = owner.__globals__
        params = getattr(owner, "__type_params__", ())
    if type(params) is not tuple or len(params) > 32:
        return text

    def resolve(head):
        alias, dot, member = head.partition(".")
        if not alias.isidentifier() or (dot and not member.isidentifier()):
            return head
        for param in params:
            if not any(type(param) is kind for kind in GENERIC_TYPES) or param.__name__ == alias:
                return head
        target = dict.get(scope, alias)
        if dot:
            if type(target) is not types.ModuleType:
                return head
            namespace = vars(target)
            name = namespace.get("__name__")
            if type(name) is not str or len(name) > 512 or sys.modules.get(name) is not target:
                return head
            target = namespace.get(member)
        for known, canonical in TYPING_FORMS:
            if target is known:
                return canonical
        if not dot:
            return class_path(target, alias, exported) or head
        # A tensor class can have a custom metaclass. Check the actual metaclass
        # without consulting an object's potentially dynamic __class__ attribute.
        if name != alias and issubclass(type(target), type):
            return f"{name}.{member}"
        return head

    # Walk nested type references, including list["Row"]. A string inside
    # Literal or the metadata portion of Annotated is data, not a forward reference.
    if bracket or "|" in text:
        try:
            tree = ast.parse(text, mode="eval")
            return expand_annotation(tree.body, lambda head, *_: (resolve(head), None))
        except (SyntaxError, ValueError, RecursionError):
            pass
    return (resolve(path) + bracket + rest)[:512]


def signature(value, doc, bound, exported=None, name=None):
    try:
        sig = inspect.signature(value, eval_str=False, **SIGNATURE)
        parameters = list(sig.parameters.values())
        if bound and parameters and parameters[0].kind in (
                inspect.Parameter.POSITIONAL_ONLY, inspect.Parameter.POSITIONAL_OR_KEYWORD):
            parameters = parameters[1:]
            sig = sig.replace(parameters=parameters)
        labels = []
        for p in parameters:
            label = str(p)
            if SIGNATURE and isinstance(p.annotation, str):
                # STRING mode in Python 3.14 represents even plain types as
                # strings. Keep quoted defaults but present the annotation
                # exactly as Signature.format does, without evaluating it.
                label = label.replace(inspect.formatannotation(p.annotation), p.annotation, 1)
            item = {"name": p.name, "label": label[:256], "kind": p.kind.name}
            if p.default is not inspect.Parameter.empty:
                item["optional"] = True
            if p.annotation is not inspect.Parameter.empty:
                item["annotation"] = live_annotation(value, p.annotation, exported)
            labels.append(item)
        rendered = sig.format(quote_annotation_strings=False) if SIGNATURE else str(sig)
        result = call_shape(rendered, labels, live_annotation(value, sig.return_annotation, exported), True)
        if not result.get("returns") and "->" in doc[:512]:
            documented = doc_signature(doc, bound, name)
            returns = documented.get("returns")
            if documented.get("return_hint_only"):
                returns = tuple_result(live_annotation(value, returns, exported), doc=True)
            if returns:
                result.update(returns=returns, return_hint_only=True)
    except Exception:
        result = doc_signature(doc, bound, name)
    if ((inspect.isfunction(value) or inspect.ismethod(value) or isinstance(value, functools.partial))
            and inspect.iscoroutinefunction(value)):
        result["async"] = True
    return result


def describe_parameters(shape, doc):
    """Attach parameter help from reST, Google and NumPy style docs."""
    params = {p["name"]: p for p in shape.get("parameters", ())}
    if not params or not doc:
        return
    lines = doc.splitlines()
    section = ""
    for i, line in enumerate(lines):
        line = line.rstrip()
        if not line or line.startswith(">>>"):
            continue
        if line in ("Args:", "Arguments:", "Parameters:", "Parameters", "Keyword Args:",
                    "Keyword Arguments:", "Other Parameters"):
            section = line
            continue
        if line.startswith(":param "):
            match = re.match(r":param (?:[\w.]+ )?(\w+)\s*:\s*(.*)", line)
        elif section:
            match = re.match(r"\s*\**(\w+)(?:\s*\([^)]*\))?\s*:\s*(.*)", line)
        else:
            continue
        if not match or match[1] not in params:
            if line[0].isalpha() and line.endswith(":"):
                section = ""
            continue
        indent = len(line) - len(line.lstrip())
        body = [match[2]] if section.endswith(":") or line.startswith(":param ") else []
        for extra in lines[i+1:i+6]:
            if not extra.strip() or len(extra) - len(extra.lstrip()) <= indent:
                break
            body.append(extra.strip())
        text = " ".join(body).strip()
        if text:
            params[match[1]].setdefault("doc", text[:320])


def return_doc(doc):
    # A prose description may list several outputs. Never treat it as a
    # guaranteed type in generated interfaces or call diagnostics.
    match = re.search(
        r"(?m)^(?:Returns\s*\n-+|Returns:|:rtype:)\s*(?:\w+\s*:\s*)?"
        r"(?:\([^)\n]+\)\s*)?([A-Za-z_][\w.]*)", doc,
    )
    if match:
        word = match.group(1).rstrip(".")
        if word.lower() not in {"the", "a", "an", "this", "true", "false", "if", "when"}:
            return word


def annotation_names(shape):
    """Only annotations bind type variables, never labels or default values."""
    annotations = [p["annotation"] for p in shape.get("parameters", ()) if "annotation" in p]
    if shape.get("returns"):
        annotations.append(shape["returns"])
    # Ignore qualified attributes and string literals such as Literal["R"].
    return re.findall(r"""(?<![\w.'"])[A-Za-z_]\w*\b(?![.'"])""", " ".join(annotations))


def record_generics(shape, names, declarations, nodes):
    """Keep editor names, but emit only ordinary unconstrained .ui binders.

    Bounds and defaults on a runtime TypeVar can be lazy expressions.
    Check available declarations without evaluating those attributes.
    """
    shape["type_parameters"] = names[:32]
    if not names:
        return
    if len(names) > 32:
        shape["unsupported_generics"] = True
    for declaration in declarations:
        if isinstance(declaration, ast.ClassDef):
            params = generic_base(declaration, nodes.imports)
            if any(not isinstance(p, ast.Name) for p in params):
                shape["unsupported_generics"] = True
        for param in getattr(declaration, "type_params", ()):
            if (not isinstance(param, ast.TypeVar) or param.bound is not None
                    or getattr(param, "default_value", None) is not None):
                shape["unsupported_generics"] = True
    for name in names[:32]:
        definitions = nodes.get(name, ())
        value = getattr(definitions[-1], "value", None) if definitions else None
        if not isinstance(value, ast.Call):
            continue
        factory = spelling(value.func)
        kind = nodes.imports.get(factory, factory).split(".")[-1]
        if (kind in ("ParamSpec", "TypeVarTuple") or len(value.args) > 1
                or any(k.arg in (None, "bound", "default") for k in value.keywords)):
            shape["unsupported_generics"] = True


def type_parameters(value, shape, owner=()):
    names = []
    for param in getattr(value, "__type_params__", ()) or getattr(value, "__parameters__", ()) or ():
        if type(param) is not typing.TypeVar:
            shape["unsupported_generics"] = True
        if hasattr(param, "__name__"):
            names.append(param.__name__)
    # Pre-PEP 695 generic functions declare type variables at module level.
    namespace = getattr(value, "__globals__", {})
    if isinstance(namespace, dict):
        for variant in [shape, *shape.get("overloads", ())]:
            for token in annotation_names(variant):
                if (token not in names and token not in owner
                        and type(dict.get(namespace, token)) is typing.TypeVar):
                    names.append(token)
    if names:
        nodes = source_index(shape.get("source"))
        if type(value) is types.FunctionType:
            declarations = (function_source(value),)
        else:
            declarations = nodes.get(shape["name"], ())
        record_generics(shape, names, declarations, nodes)


def generic_base(node, imports):
    for base in node.bases:
        if not isinstance(base, ast.Subscript):
            continue
        name = spelling(base.value)
        if (imports or {}).get(name, name).split(".")[-1] in ("Generic", "Protocol"):
            return base.slice.elts if isinstance(base.slice, ast.Tuple) else [base.slice]
    return ()


def stub_generics(nodes, imports=None):
    for node in nodes:
        if not isinstance(node, ast.ClassDef):
            continue
        if getattr(node, "type_params", None):
            return [p.name for p in node.type_params]
        params = generic_base(node, imports)
        if params:
            return [p.id for p in params if isinstance(p, ast.Name)]
    return []


def ast_call_shape(node, bound, stub):
    nodes = source_index(stub)
    resolve = None
    if nodes.primitives:
        # Keep the stub's original signature and labels for display. Only
        # inference sees translated primitives in the declaring scope.
        local = nodes.class_scope.get(node, ())
        generics = {p.name for p in getattr(node, "type_params", ())}

        def lookup(name, *_):
            if name in local or name in generics:
                return name, None
            return nodes.primitives.get(name, name), None

        def resolve(annotation):
            return expand_annotation(annotation, lookup)

    info = ast_signature(node, bound, resolve)
    if getattr(node, "type_params", None):
        record_generics(info, [p.name for p in node.type_params], (node,), nodes)
    # Follow a type alias only when the stub imports a known module and
    # the alias body is a single type. Do not resolve arbitrary expressions.
    base = info.get("returns", "").partition("[")[0]
    target = nodes.get((None, base))
    if target and hasattr(typing, "TypeAliasType"):
        mod, name = target
        alias = vars(sys.modules[mod]).get(name) if mod in sys.modules else None
        if isinstance(alias, typing.TypeAliasType):
            path = module_file(sys.modules.get(alias.__module__))
            definitions = source_index(path).get(alias.__name__)
            if definitions and isinstance(definitions[-1], ast.TypeAlias):
                body = definitions[-1].value
                if isinstance(body, ast.Subscript):
                    body = body.value
                if isinstance(body, (ast.Name, ast.Attribute)):
                    concrete = spelling(body).split(".")[-1]
                    if any(isinstance(node, ast.ClassDef) for node in nodes.get(concrete, ())):
                        info["returns"] = concrete
    return info


def merge_signatures(value, shape, bound, stub, nodes, doc, exported):
    # A parsed docstring must never override a real declaration, including
    # an overload set with different return types.
    hint = shape.pop("returns", None) if shape.pop("return_hint_only", False) else None
    func = value.__init__ if inspect.isclass(value) else value
    try:
        registered = typing.get_overloads(func)
    except Exception:
        registered = []
    alternatives = []
    if registered:
        for overload in registered[:MAX_OVERLOADS]:
            if isinstance(overload, (classmethod, staticmethod)):
                overload = overload.__func__
            alternative = signature(overload, "", bound or inspect.isclass(value), exported)
            if alternative["signature"]:
                alternatives.append(alternative)
    else:
        functions = [node for node in nodes if isinstance(node, FUNCTIONS)]
        for node in functions[:MAX_OVERLOADS]:
            alternatives.append(ast_call_shape(node, bound or inspect.isclass(value), stub))
        if alternatives:
            # A native callable may expose only a placeholder (*args, **kw)
            # or positional-only C argument names. Prefer a precise stub when
            # runtime inspection is uninformative, preserve runtime defaults.
            first = alternatives[0]
            if not shape.get("signature_known") or (
                    shape["parameters"] and
                    all(p["kind"].startswith("VAR_") for p in shape["parameters"])):
                shape.update(first)
                if len(functions) > 1:
                    shape.pop("signature_known", None)
                    shape["signature_hint_only"] = True
            elif (len(functions) == 1 and first.get("signature_known")
                    and not any(p.get("annotation") for p in shape["parameters"])
                    and any(p.get("annotation") for p in first["parameters"])
                    and [p["name"] for p in first["parameters"]]
                        == [p["name"] for p in shape["parameters"]]):
                shape.update(first)
            if first.get("returns"):
                returns = {a.get("returns") for a in alternatives}
                if len(returns) == 1 and not shape.get("returns"):
                    shape["returns"] = first["returns"]
                elif len(returns) > 1 and shape.get("signature_hint_only"):
                    # Avoid claiming a unique return on ambiguous dispatch.
                    shape.pop("returns", None)
            if not shape.get("source"):
                shape.update(source=stub, line=functions[0].lineno - 1)
    if len(alternatives) > 1 or registered:
        shape["overloads"] = alternatives
    if hint and not shape.get("returns") and not any(alt.get("returns") for alt in alternatives):
        shape.update(returns=hint, return_hint_only=True)
    for alternative in [shape, *shape.get("overloads", ())]:
        describe_parameters(alternative, doc)


def returns_of(node):
    """Yield returns in control-flow blocks, excluding nested definitions."""
    for child in ast.iter_child_nodes(node):
        if isinstance(child, ast.Return):
            yield child.value
        elif isinstance(child, (ast.If, ast.For, ast.While, ast.With, ast.Try,
                                ast.ExceptHandler, ast.Match, ast.match_case)):
            yield from returns_of(child)


def source_hints(value, shape, bound, exported):
    """Keep simple runtime-free return relationships as editor hints."""
    if shape.get("returns") not in (None, "Any", "typing.Any"):
        return
    if type(value) is not types.FunctionType:
        return
    node = function_source(value)
    if not node:
        return
    names = {p["name"] for p in shape["parameters"]}
    pos = node.args.posonlyargs + node.args.args
    hints = set()
    shadowed = None
    for expr in returns_of(node):
        if isinstance(expr, ast.Name):
            if bound and pos and expr.id == pos[0].arg:
                hints.add(("returns", "Self"))
            elif expr.id in names:
                hints.add(("return_parameter", expr.id))
            else:
                return
        elif isinstance(expr, ast.Call) and isinstance(expr.func, ast.Name):
            # Only a genuine global reference can be resolved against the
            # module. Parameters, closures and assignments can shadow it.
            name = expr.func.id
            if shadowed is None:
                code = value.__code__
                shadowed = set(code.co_varnames + code.co_freevars + code.co_cellvars)
                for child in ast.walk(node):
                    if isinstance(child, ast.Global):
                        shadowed.update(child.names)
            if name in shadowed:
                return
            path = class_path(dict.get(value.__globals__, name), name, exported)
            if not path:
                return
            hints.add(("returns", path))
        else:
            return
    if len(hints) == 1:
        key, hint = hints.pop()
        shape[key] = hint
        shape["return_hint_only"] = True


@functools.lru_cache(maxsize=512)
def delegates(function):
    """Find transparent *args/**kwargs calls via self or a local alias."""
    node = function_source(function)
    if (not node or not node.args.vararg or node.args.kwonlyargs
            or isinstance(node, ast.AsyncFunctionDef)):
        return ()
    pos = node.args.posonlyargs + node.args.args
    if len(pos) != 1:
        return ()
    aliases = {}
    other = []
    for stmt in node.body:
        if (isinstance(stmt, ast.Assign) and len(stmt.targets) == 1
                and isinstance(stmt.targets[0], ast.Name)):
            name = stmt.targets[0].id
            aliases[name] = None if name in aliases else stmt
            other.append(stmt.value)
        else:
            other.append(stmt)
    # A branch, exception target or loop can rebind a previously direct
    # alias. Writes in a nested function belong to a different scope.
    rebound = scope_bindings(other)
    inputs = {pos[0].arg, node.args.vararg.arg}
    if node.args.kwarg:
        inputs.add(node.args.kwarg.arg)
    if not inputs.isdisjoint(aliases) or not inputs.isdisjoint(rebound):
        return ()
    names = []
    for result in returns_of(node):
        if not isinstance(result, ast.Call):
            continue
        target = result.func
        if isinstance(target, ast.Name) and target.id in aliases:
            assignment = aliases[target.id]
            if (not assignment or target.id in rebound
                    or (assignment.lineno, assignment.col_offset) >= (result.lineno, result.col_offset)):
                return ()
            target = assignment.value
        choices = (target.body, target.orelse) if isinstance(target, ast.IfExp) else (target,)
        methods = [attr.attr for attr in choices
                   if isinstance(attr, ast.Attribute) and isinstance(attr.value, ast.Name)
                   and attr.value.id == pos[0].arg]
        if not methods:
            continue
        if not (len(methods) == len(choices) and len(result.args) == 1
                and isinstance(result.args[0], ast.Starred)
                and isinstance(result.args[0].value, ast.Name)
                and result.args[0].value.id == node.args.vararg.arg):
            return ()
        if node.args.kwarg:
            if not (len(result.keywords) == 1 and result.keywords[0].arg is None
                    and isinstance(result.keywords[0].value, ast.Name)
                    and result.keywords[0].value.id == node.args.kwarg.arg):
                return ()
        elif result.keywords:
            return ()
        names.extend(methods)
    return tuple(names)


def forwarded_call(cls, value, shape, exported):
    """Suggest a concrete method when a callable delegates to its override.

    This remains a hint. A dynamic branch, hook or decorator may change
    the signature or return, so it can never justify a diagnostic.
    """
    if (type(value) is not types.FunctionType or shape.get("binding") != "instance"
            or shape.get("async") or shape.get("overloads")
            or shape.get("returns") not in (None, "Any", "typing.Any")):
        return
    pending = [value]
    seen = set()
    candidates = {}
    missing = object()
    while pending and len(seen) < 8:
        target = pending.pop()
        if target in seen:
            continue
        seen.add(target)
        for name in delegates(target):
            method = inspect.getattr_static(cls, name, missing)
            if public(name) and (type(method) is not types.FunctionType or not delegates(method)):
                # Unannotated and abstract targets also count when testing
                # uniqueness. A U subclass may implement the method itself.
                candidates[name] = method
            elif type(method) is types.FunctionType:
                pending.append(method)
    if len(candidates) != 1 or any(target not in seen for target in pending):
        return
    name, method = next(iter(candidates.items()))
    if method is not missing and type(method) is not types.FunctionType:
        return
    shape["delegate"] = name
    if method is missing:
        return
    hint = signature(method, "", True, exported)
    if hint.get("returns") or any(p.get("annotation") for p in hint["parameters"]):
        shape.update(hint)
        shape.pop("signature_known", None)
        shape["return_hint_only"] = True
        shape["signature_hint_only"] = True


def async_property(item):
    # An attribute access gets the coroutine. Keep the awaited annotation
    # for editor metadata while widening the .ui field to any.
    item["async"] = True
    item["awaited"] = item.get("returns") or "any"
    item["returns"] = "any"


def entry(name, value, exported, *, member=False, binding=None, stub=None, nodes=(), owner=(),
          record=None):
    if inspect.ismodule(value):
        kind = "module"
    elif inspect.isclass(value) and not member:
        kind = "class"
    elif callable(value):
        kind = "function"
    else:
        kind = "value"
    source, line = location(value)
    result = {"name": name, "kind": kind, "source": source, "line": line}
    if kind == "module":
        result["module"] = value.__name__
    if kind == "class":
        qualified = class_path(value, None, exported)
        if qualified:
            result["qualified"] = qualified
    if kind == "value":
        result["returns"] = type(value).__name__
        if isinstance(value, property) and value.fget is not None:
            getter = signature(value.fget, "", True, exported)
            result["returns"] = getter.get("returns", "any")
            if getter.get("async"):
                result["async"] = True
            result["readonly"] = value.fset is None
            result["source"], result["line"] = location(value.fget)
        elif type(value) in (int, float, bool, str, bytes, type(None)):
            result["doc"] = repr(value)[:256]
            return result
        elif inspect.isdatadescriptor(value):
            # The type of a descriptor is not the type it returns.
            result["returns"] = "any"
        for node in nodes:
            if isinstance(node, ast.AnnAssign):
                result["returns"] = spelling(node.annotation)
            elif isinstance(node, FUNCTIONS):
                if any(isinstance(d, ast.Attribute) and d.attr in ("setter", "deleter")
                       for d in node.decorator_list):
                    continue
                if node.returns:
                    result["returns"] = spelling(node.returns)
                if coroutine_definition(node):
                    result["async"] = True
            if not result["source"]:
                result.update(source=stub, line=node.lineno - 1)
        if result.get("async"):
            async_property(result)
    doc = getattr(value, "__doc__", None)
    doc = inspect.cleandoc(doc[:12000]) if isinstance(doc, str) else ""
    if doc:
        result["doc"] = doc[:1024 if member else 4096]
    if record is not None:
        # NamedTuple constructors use __new__. TypedDict is a plain mapping
        # factory. Neither gets its call contract from an inherited __init__.
        record.describe(result)
        type_parameters(value, result)
        return result
    if kind in ("class", "function"):
        bound = binding in ("instance", "class")
        if binding:
            result["binding"] = binding
        if (kind == "function" and not inspect.isroutine(value)
                and not isinstance(value, (type, functools.partial))):
            result["instance_type"] = type(value).__name__
            if inspect.iscoroutinefunction(inspect.getattr_static(type(value), "__call__", None)):
                result["async"] = True
        result.update(signature(value, doc, bound, exported, name))
        merge_signatures(value, result, bound, stub, nodes, doc, exported)
        type_parameters(value, result, owner)
        if kind == "class":
            # A constructor describes instance creation, even if its __init__
            # annotation says None.
            for call in [result, *result.get("overloads", ())]:
                call.pop("returns", None)
                call["signature"] = call["signature"].split(" -> ", 1)[0]
        else:
            if not result.get("async"):
                source_hints(value, result, bound, exported)
            if not result.get("returns"):
                hint = return_doc(doc)
                if hint:
                    result.update(returns=hint, return_hint_only=True)
    return result


def constructor_fields(init):
    """Discover directly assigned public fields without constructing an object."""
    if not isinstance(init, FUNCTIONS):
        return
    pos = init.args.posonlyargs + init.args.args
    if not pos:
        return
    args = {arg.arg: arg.annotation for arg in pos + init.args.kwonlyargs}
    for stmt in init.body:
        if isinstance(stmt, ast.AnnAssign):
            field, typ = stmt.target, stmt.annotation
        elif isinstance(stmt, ast.Assign) and len(stmt.targets) == 1:
            field = stmt.targets[0]
            typ = args.get(stmt.value.id) if isinstance(stmt.value, ast.Name) else None
        else:
            continue
        if (isinstance(field, ast.Attribute) and isinstance(field.value, ast.Name)
                and field.value.id == pos[0].arg and public(field.attr)):
            yield field.attr, typ, field.lineno - 1


@functools.lru_cache(maxsize=1)
def mapping_methods():
    """TypedDict constructs a dict. Inspect only its built-in descriptors."""
    methods = []
    for name, method in sorted(vars(dict).items()):
        if not public(name) or type(method) not in (
                types.MethodDescriptorType, types.ClassMethodDescriptorType):
            continue
        binding = "class" if type(method) is types.ClassMethodDescriptorType else "instance"
        item = {"name": name, "kind": "function", "binding": binding,
                "doc": (method.__doc__ or "")[:1024]}
        # pop and update have no introspectable signature on some versions.
        # Keep the method without deriving call restrictions from prose.
        shape = signature(method, "", True)
        if shape.get("signature_known"):
            item.update(shape)
        methods.append(item)
    return methods


class Record(typing.NamedTuple):
    """Fields in declaration order. Mapping keys never become attributes."""
    mapping: bool
    fields: dict
    project: bool = True

    def slots(self):
        if self.mapping or not self.project or not 1 <= len(self.fields) <= 32:
            return None
        # The number of slots is known independently of the annotations.
        # A dynamic field must neither erase other slots nor inject extra ones.
        slots = [tuple_result(f["returns"], slot=True) or "Any" for f in self.fields.values()]
        result = "tuple[" + ", ".join(slots) + "]"
        return result if len(result) <= 512 else None

    def describe(self, item):
        if self.mapping:
            item.update(typed_dict=True, typed_dict_keys=list(self.fields.values()),
                        members=mapping_methods())
            return
        item["named_tuple"] = True
        slots = self.slots()
        if slots:
            item["tuple_base"] = slots
        params = []
        for field in self.fields.values():
            name, typ = field["name"], field["returns"]
            # Rendering a live default could execute user-defined __repr__.
            label = f"{name}: {typ}" + ("=..." if field.get("optional") else "")
            param = {"name": name, "annotation": typ, "label": label[:256],
                     "kind": "POSITIONAL_OR_KEYWORD"}
            if field.get("optional"):
                param["optional"] = True
            params.append(param)
        item.update(call_shape("(" + ", ".join(p["label"] for p in params) + ")", params, "", True))

    def members(self):
        if not self.mapping:
            for field in self.fields.values():
                if public(field["name"]):
                    yield dict(field, kind="value", readonly=True)


def mapping_field(field, required, readonly=False):
    """Unwrap PEP 655 and 705 markers in already qualified type syntax."""
    try:
        node = ast.parse(field["returns"], mode="eval").body
    except (SyntaxError, ValueError, RecursionError):
        node = None
    for _ in range(8):
        if not isinstance(node, ast.Subscript):
            break
        module, _, name = spelling(node.value).rpartition(".")
        if module not in ("typing", "typing_extensions") or local_module(module):
            break
        if name == "Annotated" and isinstance(node.slice, ast.Tuple) and node.slice.elts:
            node = node.slice.elts[0]
        elif name in ("Required", "NotRequired", "ReadOnly"):
            if name == "ReadOnly":
                readonly = True
            else:
                required = name == "Required"
            node = node.slice
        else:
            break
        field["returns"] = spelling(node) or "Any"
    if type(required) is bool:
        field["required"] = required
    if readonly:
        field["readonly"] = True
    return field


def bound_fields(fields, parameters, arguments):
    """Substitute only type names, keeping source locations and key qualifiers."""
    if not parameters:
        return fields
    if len(parameters) > 32:
        return {}
    if len(arguments) != len(parameters):
        arguments = ["Any"] * len(parameters)
    substitutions = dict(zip(parameters, arguments))
    result = {}
    for name, field in fields.items():
        try:
            node = ast.parse(field["returns"], mode="eval").body
            typ = expand_annotation(node, lambda key, *_: (substitutions.get(key, key), None))
        except (SyntaxError, ValueError, RecursionError):
            typ = "Any"
        result[name] = dict(field, returns=typ)
    return result


def live_record(value, exported, records):
    """Use only established CPython record shapes, without constructing an instance."""
    extensions = sys.modules.get("typing_extensions")
    extra = vars(extensions) if type(extensions) is types.ModuleType else {}
    mapping = type(value) is vars(typing).get("_TypedDictMeta") or type(value) is extra.get("_TypedDictMeta")
    if not mapping and type(value) is not type:
        return None
    namespace = type.__dict__["__dict__"].__get__(value)
    if mapping:
        required = namespace.get("__required_keys__")
        optional = namespace.get("__optional_keys__")
        readonly = namespace.get("__readonly_keys__", frozenset())
        if any(type(keys) is not frozenset or len(keys) > 256 or any(type(k) is not str for k in keys)
               for keys in (required, optional, readonly)):
            return Record(True, {})
        hints = annotations(value)
        if len(hints) > 256:
            return Record(True, {})
        keys = required | optional
        if len(keys) > 256:
            return Record(True, {})
        names = [name for name in hints if type(name) is str and name in keys]
        names.extend(sorted(keys.difference(names)))
    else:
        original = namespace.get("__orig_bases__")
        if (type(original) is not tuple or not 1 <= len(original) <= 2
                or not any(t is typing.NamedTuple or t is not None and t is extra.get("NamedTuple")
                           for t in original)
                or not any(t is tuple for t in value.__bases__)):
            return None
        names = namespace.get("_fields")
        new = namespace.get("__new__")
        if (type(names) is not tuple or len(names) > 256
                or any(type(n) is not str or type(namespace.get(n)) is not type(Record.fields)
                       for n in names)
                or type(new) is not staticmethod or type(new.__func__) is not types.FunctionType
                or new.__func__.__code__.co_filename != "<string>"
                or new.__func__.__code__.co_varnames != ("_cls", *names)
                or "__signature__" in namespace):
            return None
        first_default = len(names) - len(new.__func__.__defaults__ or ())
        hints = annotations(value)
    declared = records.declared_record(value)
    if declared and (mapping != declared.mapping or not mapping and tuple(declared.fields) != names):
        declared = None
    fields = {}
    for index, name in enumerate(names):
        if len(name) > 512:
            return Record(True, {}) if mapping else None
        if declared and name in declared.fields:
            # Resolve type aliases and inherited generics in the defining
            # namespace. Postponed annotations can fool CPython's key sets.
            field = declared.fields[name].copy()
        else:
            typ = hints.get(name, "Any")
            if type(typ) is typing.ForwardRef:
                typ = typ.__forward_arg__
            if mapping:
                for _ in range(8):
                    origin = typing.get_origin(typ)
                    if origin is None or not any(origin is item and label in (
                            "typing.ReadOnly", "typing.Required", "typing.NotRequired", "typing.Annotated")
                            for item, label in TYPING_FORMS):
                        break
                    typ = typing.get_args(typ)[0]
            field = {"name": name, "returns": live_annotation(value, typ, exported) or "Any"}
            if mapping:
                mapping_field(field, name in required, name in readonly)
        if not mapping:
            field.pop("optional", None)
            if index >= first_default:
                field["optional"] = True
        fields[name] = field
    return Record(mapping, fields, TUPLE_PROTOCOLS.isdisjoint(namespace))


class LiveDataClass(typing.NamedTuple):
    fields: dict
    frozen: bool
    generated: bool

    def constructor(self, shape):
        # InitVar[T] accepts T in a generated initializer. Preserve the
        # original signature label and leave explicit initializers alone.
        if self.generated:
            for param in shape.get("parameters", ()):
                if self.fields.get(param["name"]) == "init":
                    raw = param.get("annotation", "")
                    inner = raw.partition("[")[2]
                    param["annotation"] = inner[:-1] if inner.endswith("]") else "any"


def live_dataclass(value):
    """Read CPython's own field records without calling field factories."""
    if not issubclass(type(value), type):
        return None
    namespace = type.__dict__["__dict__"].__get__(value)
    fields = namespace.get("__dataclass_fields__")
    params = namespace.get("__dataclass_params__")
    module = sys.modules.get("dataclasses")
    if (type(fields) is not dict or len(fields) > MAX_MEMBERS
            or type(module) is not types.ModuleType):
        return None
    dc = vars(module)
    if (type(params) is not dc.get("_DataclassParams") or type(dc.get("__file__")) is not str
            or dc.get("__file__") != os.path.join(os.path.dirname(os.__file__), "dataclasses.py")):
        return None
    categories = {}
    for name, field in fields.items():
        if type(name) is not str or type(field) is not dc.get("Field"):
            return None
        if field._field_type is dc.get("_FIELD"):
            categories[name] = "field"
        elif field._field_type is dc.get("_FIELD_INITVAR"):
            categories[name] = "init"
        else:
            categories[name] = "class"
    # Additional decorators can replace either generated function.
    setter = namespace.get("__setattr__")
    frozen = (params.frozen is True and type(setter) is types.FunctionType
              and "FrozenInstanceError" in setter.__code__.co_freevars)
    init = namespace.get("__init__")
    generated = (params.init is True and type(init) is types.FunctionType
                 and init.__code__.co_filename == "<string>")
    return LiveDataClass(categories, frozen, generated)


def class_members(value, exported_stub, exported_name, exported, data):
    # Inherited methods keep the source and stub of the defining class.
    # Never instantiate a class or invoke properties to inspect its members.
    members = {}
    types_by_name = {}
    stubs = {}
    locations = {}
    for cls in reversed(value.__mro__):
        path = module_file(sys.modules.get(cls.__module__))
        stub = stub_file(path)
        cls_name = cls.__name__
        if cls is value and exported_stub and exported_name in source_index(exported_stub):
            stub = exported_stub
            cls_name = exported_name
        definitions = class_stub(stub, cls_name)
        params = vars(cls).get("__parameters__")
        owner = ([p.__name__ for p in params[:32] if type(p) is typing.TypeVar]
                 if type(params) is tuple else [])
        if not owner and stub:
            owner = stub_generics(source_index(stub).get(cls_name, ()))
        for name, attr in vars(cls).items():
            # object supplies fallback comparisons for every class. They
            # provide no evidence of the result of a user-defined comparison.
            if cls is object and name in COMPARISONS:
                continue
            if public(name) or name in PROTOCOLS:
                declaration = (stub, definitions.get(name, ()), owner)
                # A subclass may expose the very same method again, even
                # under another name. Keep its original stub only if identity
                # matches and there is no more specific declaration.
                if not declaration[1] and type(attr) in (
                        types.FunctionType, types.MethodDescriptorType,
                        types.WrapperDescriptorType, types.ClassMethodDescriptorType):
                    original = name if members.get(name) is attr else attr.__name__
                    if members.get(original) is attr:
                        declaration = stubs[original]
                members[name] = attr
                stubs[name] = declaration
        for name, typ in annotations(cls).items():
            # KW_ONLY markers don't appear in the dataclass field table.
            if data and "__dataclass_fields__" in vars(cls) and name not in data.fields:
                continue
            if public(name):
                types_by_name[name] = live_annotation(cls, typ, exported)
                nodes = source_index(path).get((cls.__name__, name))
                if nodes:
                    locations[name] = path, nodes[-1].lineno - 1
        # Include straight-line instance fields from constructor source. This
        # discovers the public surface without constructing arbitrary objects.
        for init in source_index(path).get((cls.__name__, "__init__"), ()):
            for name, annotation_node, line in constructor_fields(init):
                if name not in members:
                    given = live_annotation(cls, spelling(annotation_node), exported)
                    types_by_name.setdefault(name, given or "any")
                    locations.setdefault(name, (path, line))
        for node in source_index(stub).get(cls_name, ()):
            if isinstance(node, ast.ClassDef):
                for part in node.body:
                    if isinstance(part, ast.AnnAssign) and public(declared_name(part)):
                        name = declared_name(part)
                        types_by_name[name] = spelling(part.annotation)
                        locations[name] = (stub, part.lineno - 1)
    if data:
        # A callable stored as a field default belongs to the instance.
        # Use its field annotation instead of binding the first parameter.
        for name in types_by_name:
            if data.fields.get(name) == "field" and callable(members.get(name)):
                members.pop(name)
    for name, attr in sorted(members.items()):
        try:
            binding = None
            if isinstance(attr, staticmethod):
                binding, attr = "static", attr.__func__
            elif isinstance(attr, classmethod):
                binding, attr = "class", attr.__func__
            elif isinstance(attr, types.ClassMethodDescriptorType):
                binding = "class"
            elif inspect.isfunction(attr) or inspect.ismethoddescriptor(attr):
                binding = "instance"
            stub, nodes, owner = stubs[name]
            item = entry(name, attr, exported, member=True, binding=binding, stub=stub,
                         nodes=nodes, owner=owner)
            if item["kind"] == "value" and name in types_by_name and not item.get("async"):
                item["returns"] = types_by_name[name] or "any"
            if name == "__call__" and item["kind"] == "function":
                forwarded_call(value, attr, item, exported)
            if not item.get("source") and name in locations:
                item["source"], item["line"] = locations[name]
            yield item
        except Exception:
            continue
    for name, typ in sorted(types_by_name.items()):
        if name not in members:
            path, line = locations.get(name, (None, 0))
            yield {"name": name, "kind": "value", "returns": typ or "any",
                   "source": path, "line": line}


class TupleHints:
    """Read a tuple subclass's slots only from modules already loaded by the package."""

    def __init__(self, module):
        self.module = module
        self.files = {}
        self.cache = {}
        self.results = {}

    def declarations(self, module, namespace):
        if module not in self.files:
            path = namespace.get("__file__")
            if len(self.files) >= 16 or type(path) is not str:
                return None
            path = os.path.abspath(path)
            path = stub_file(path) or path
            if not path.endswith((".pyi", ".py")):
                return None
            origin = module if module != self.module else None
            declarations = Declarations(path, False, origin)
            declarations.loaded_base = lambda alias, target: self.loaded_base(namespace, alias, target)
            self.files[module] = declarations
        return self.files[module]

    def loaded_base(self, namespace, alias, target):
        """Consult a sibling declaration only for an already bound runtime class."""
        package = namespace.get("__package__")
        if type(package) is not str or package.partition(".")[0] != self.module.partition(".")[0]:
            return None
        module, _, original = (package + target).rpartition(".")
        source = sys.modules.get(module)
        value = namespace.get(alias)
        if (type(source) is not types.ModuleType or vars(source).get(original) is not value
                or not issubclass(type(value), type)
                or type.__dict__["__module__"].__get__(value) != module
                or type.__dict__["__name__"].__get__(value) != original):
            return None
        other = self.declarations(module, vars(source))
        if other:
            return other, original

    def declared_record(self, cls):
        module = type.__dict__["__module__"].__get__(cls)
        name = type.__dict__["__name__"].__get__(cls)
        if type(module) is not str or module.partition(".")[0] != self.module.partition(".")[0]:
            return None
        source = sys.modules.get(module)
        if type(source) is not types.ModuleType or vars(source).get(name) is not cls:
            return None
        declarations = self.declarations(module, vars(source))
        return declarations.record(name) if declarations else None

    @staticmethod
    def describe_result(module, name, declarations, slots, record, cls=None):
        """Index a sibling result by its nominal type, never as a public export."""
        if not public(name) or (name, "__getattribute__") in declarations.nodes:
            return
        if cls is not None:
            if type(cls) is not type:
                return
            origin = type.__dict__["__module__"].__get__(cls)
            identity = type.__dict__["__qualname__"].__get__(cls)
            if (type(origin) is not str or origin != module or type(identity) is not str
                    or identity != name or "__getattribute__" in vars(cls)):
                return
        node = declarations.nodes[name][-1]
        path = f"{module}.{name}"
        result = {"name": name, "kind": "class", "qualified": path,
                  "source": declarations.path, "line": node.lineno - 1, "tuple_base": slots}
        if record:
            result["named_tuple"] = True
            members = list(record.members())
        else:
            # A positional tuple shape alone says nothing about attribute
            # names or order. Require a read-only declaration and, for a live
            # class, a matching descriptor. Never instantiate or read a field.
            # The declaration index omits unannotated writes. A later
            # assignment, deletion or import can replace a property or
            # intercept every field access, even inside a conditional.
            writes = scope_bindings(n for n in node.body if not isinstance(n, ast.FunctionDef))
            if "__getattribute__" in writes or "*" in writes:
                return
            members = []
            for getter in node.body:
                if (not isinstance(getter, ast.FunctionDef) or not public(getter.name)
                        or getter.name in writes
                        or len(declarations.nodes[name, getter.name]) != 1
                        or len(getter.decorator_list) != 1 or getter.returns is None
                        or declarations.imported(getter.decorator_list[0], getter) != "builtins.property"):
                    continue
                if cls is not None:
                    attr = vars(cls).get(getter.name)
                    if type(attr) is property:
                        if attr.fget is None or attr.fset is not None:
                            continue
                    elif (type(attr) is not types.MemberDescriptorType
                          or attr.__objclass__ is not cls or attr.__name__ != getter.name):
                        continue
                hint = tuple_result(declarations.annotation(getter.returns, getter), slot=True)
                if hint:
                    members.append({"name": getter.name, "kind": "value", "readonly": True,
                                    "returns": hint, "source": declarations.path,
                                    "line": getter.lineno - 1})
                    if len(members) > 32:
                        return
        if members:
            return dict(result, members=members)

    def slots(self, text):
        if not text or len(text) > 512 or not all(p.isidentifier() for p in text.split(".")):
            return None
        module, _, name = text.rpartition(".")
        module = module or self.module
        if module.partition(".")[0] != self.module.partition(".")[0]:
            return None
        key = (module, name)
        if key in self.cache:
            return self.cache[key]
        source = sys.modules.get(module)
        if type(source) is not types.ModuleType or len(self.cache) >= 256:
            return None
        namespace = vars(source)
        if type(namespace.get("__name__")) is not str or namespace["__name__"] != module:
            return None
        cls = namespace.get(name)
        if (not issubclass(type(cls), type)
                or not any(base is tuple for base in type.__dict__["__bases__"].__get__(cls))
                or not TUPLE_PROTOCOLS.isdisjoint(type.__dict__["__dict__"].__get__(cls))):
            return None
        declarations = self.declarations(module, namespace)
        record = None
        if declarations and declarations.record(name):
            # A post-definition edit may have replaced the generated slots.
            record = live_record(cls, self.module, self)
            slots = record.slots() if record else None
        else:
            slots = declarations.tuple_base(name) if declarations else None
        self.cache[key] = slots
        if slots and module != self.module:
            result = self.describe_result(module, name, declarations, slots, record, cls)
            if result:
                self.results[result["qualified"]] = result
        return slots

    def attach(self, item):
        if item["kind"] == "class":
            slots = self.slots(item.get("qualified") or item["name"])
            if slots:
                item["tuple_base"] = slots
        elif item["kind"] == "function":
            for shape in [item, *item.get("overloads", ())]:
                if shape.get("async") or shape.get("return_hint_only"):
                    continue
                slots = self.slots(shape.get("returns"))
                if slots:
                    # Preserve the nominal return for ordinary member lookup.
                    shape["tuple_hint"] = slots


def call_shapes(items):
    for item in items:
        for value in (item, *item.get("members", ())):
            if value["kind"] == "function":
                yield value
                yield from value.get("overloads", ())


def include_tuple_results(data, candidates, count, size):
    """Retain only reachable, proven returns after overlay and truncation."""
    if not candidates:
        return data
    items = data["items"]
    visible = {item.get("qualified") for item in items if item["kind"] == "class"}
    hidden = {}
    for shape in call_shapes(items):
        path = shape.get("returns")
        if path in hidden or path in visible:
            continue
        result = candidates.get(path)
        if result and result["tuple_base"] == shape.get("tuple_hint"):
            count += len(result["members"])
            size += len(json.dumps({path: result}))
            if len(items) + len(hidden) >= MAX_ITEMS or count > MAX_MEMBERS or size > MAX_BYTES:
                data["truncated"] = True
                break
            hidden[path] = result
    if hidden:
        data["tuple_results"] = hidden
    return data


def native_namespace(module, parts):
    """Resolve an already loaded namespace without importing or calling descriptors."""
    path = module.__name__
    for index, part in enumerate(parts):
        value = vars(module).get(part)
        if type(value) is not types.ModuleType:
            break
        path += "." + part
        if sys.modules.get(path) is not value:
            return None
        module = value
    else:
        return vars(module), False
    # Some native packages expose a stub module as a table of static
    # methods. Only a plain class or an instance without per-instance
    # storage can prove the exported method's identity this way.
    if index + 1 != len(parts) or type(type(value)) is not type:
        return None
    cls = value if type(value) is type else type(value)
    origin = type.__dict__["__module__"].__get__(cls)
    name = type.__dict__["__name__"].__get__(cls)
    if type(origin) is not str or origin != path or vars(module).get(name) is not cls:
        return None
    namespace = vars(cls)
    if type(value) is not type:
        bases = type.__dict__["__bases__"].__get__(cls)
        if (len(bases) != 1 or bases[0] is not object or "__dict__" in namespace
                or "__getattribute__" in namespace):
            return None
    return namespace, True


def native_reexports(module, path, local):
    """Use an in-package stub only for opaque, identical native callables."""
    matches = {}
    if not local.stars or type(module) is not types.ModuleType:
        return matches
    package = module.__name__
    directory = os.path.realpath(os.path.dirname(path))
    for source in local.stars:
        if source.startswith("."):
            source = package + source
        if not source.startswith(package + ".") or len(source) > 512:
            continue
        parts = source[len(package) + 1:].split(".")
        if len(parts) > 8 or not all(p.isidentifier() and p.isascii() for p in parts):
            continue
        resolved = native_namespace(module, parts)
        if not resolved:
            continue
        namespace, static = resolved
        base = os.path.join(directory, *parts)
        stub = next((p for p in (base + ".pyi", os.path.join(base, "__init__.pyi"))
                     if os.path.realpath(p) == p and os.path.isfile(p)), None)
        if not stub:
            continue
        declarations = source_index(stub)
        if "*" in declarations.bindings:
            continue
        exports = None
        if "__all__" in declarations:
            names = getattr(declarations["__all__"][-1], "value", None)
            if (not isinstance(names, (ast.List, ast.Tuple)) or len(names.elts) > MAX_ITEMS
                    or not all(isinstance(n, ast.Constant) and type(n.value) is str for n in names.elts)):
                continue
            exports = {n.value for n in names.elts}
        for name, group in declarations.items():
            if (not public(name) or name in local or exports is not None and name not in exports
                    or not 1 <= len(group) <= MAX_OVERLOADS):
                continue
            value = vars(module).get(name)
            if type(value) is not types.BuiltinFunctionType or value.__text_signature__:
                continue
            target = namespace.get(name)
            if static:
                if type(target) is not staticmethod:
                    continue
                target = target.__func__
            if value is not target:
                continue
            if all(isinstance(fn, ast.FunctionDef) and (
                    not fn.decorator_list if len(group) == 1 else
                    len(fn.decorator_list) == 1
                    and typing_marker(fn.decorator_list[0], declarations.bindings, "overload"))
                    for fn in group):
                matches[name] = (value, stub, group) if name not in matches else None
    return matches


def collect(module):
    path = module_file(module)
    stub = stub_file(path)
    # Reserve source budget for the inspected module and its adjacent stub.
    local = source_index(path)
    declared = source_index(stub)
    reexports = native_reexports(module, path, local)
    dependencies = set()
    hints = annotations(module)
    tuples = TupleHints(module.__name__)
    items = []
    classes = []
    size = count = 0
    truncated = False
    for name in sorted({k for k in dir(module) if public(k)}):
        if len(items) >= MAX_ITEMS or size >= MAX_BYTES:
            truncated = True
            break
        try:
            value = getattr(module, name)
            key = (name, "__init__") if inspect.isclass(value) else name
            record = live_record(value, module.__name__, tuples) if inspect.isclass(value) else None
            origin, nodes = stub, declared.get(key, ())
            candidate = reexports.get(name)
            if not nodes and candidate and candidate[0] is value:
                _, origin, nodes = candidate
                dependencies.add(origin)
            item = entry(name, value, module.__name__, stub=origin, nodes=nodes, record=record)
            if item["kind"] == "value" and name in hints:
                item["returns"] = annotation(hints[name]) or "any"
            if not item["source"] and name in local:
                item["source"], item["line"] = path, local[name][-1].lineno - 1
            if not item["source"] and name in declared:
                item["source"], item["line"] = stub, declared[name][0].lineno - 1
            if item["kind"] == "class":
                if not item.get("type_parameters"):
                    generics = stub_generics(declared.get(name, ()))
                    if generics:
                        record_generics(item, generics, declared[name], declared)
                if record and record.mapping:
                    # Key details and inherited methods share the same budget.
                    count += len(record.fields) + len(item["members"])
                    if count > MAX_MEMBERS:
                        truncated = True
                        break
                else:
                    data = live_dataclass(value) if not record else None
                    if data:
                        data.constructor(item)
                    classes.append((item, value, data, record))
            if not record:
                tuples.attach(item)
            size += len(json.dumps(item))
            items.append(item)
        except Exception:
            continue
    for item, cls, data, record in classes:
        # Share the budget across all classes, including inherited methods.
        if count >= MAX_MEMBERS or size >= MAX_BYTES:
            truncated = True
            break
        item["members"] = []
        try:
            if record:
                for field in record.members():
                    if count >= MAX_MEMBERS or size >= MAX_BYTES:
                        truncated = True
                        break
                    item["members"].append(field)
                    size += len(json.dumps(field))
                    count += 1
            for member in class_members(cls, stub, item["name"], module.__name__, data):
                if record and (member["name"] in record.fields or member["name"] == "__init__"):
                    continue
                if data:
                    category = data.fields.get(member["name"])
                    if category == "init":
                        continue
                    if category == "field" and data.frozen:
                        member["readonly"] = True
                    if member["name"] == "__init__":
                        data.constructor(member)
                if count >= MAX_MEMBERS or size >= MAX_BYTES:
                    truncated = True
                    break
                tuples.attach(member)
                item["members"].append(member)
                size += len(json.dumps(member))
                count += 1
        except Exception:
            continue
    dependencies.update(file.path for file in tuples.files.values())
    data = {"source": path, "items": items, "truncated": truncated,
            "dependencies": sorted(dependencies)}
    return include_tuple_results(data, tuples.results, count, size)



# Local declarations. Read syntax with the same per-file and process
# budgets as live inspection. Never import a package to find its stub.
def decorators(node):
    return {spelling(d).rsplit(".", 1)[-1] for d in node.decorator_list}


class DataField(typing.NamedTuple):
    category: str
    parameter: dict | None
    class_default: bool


class DataClass(typing.NamedTuple):
    fields: dict
    frozen: bool
    initializer: dict | None


@functools.lru_cache(maxsize=4)
def local_module(module):
    # A local module can shadow the standard library. Do not import it or
    # consult arbitrary module finders while inspecting declarations.
    return any(os.path.isfile(base + suffix)
               for base in (module, os.path.join(module, "__init__"))
               for suffix in (".py", ".pyi"))


def data_options(call, known):
    """Accept explicit named options only. Never evaluate defaults or flags."""
    if call.args or any(kw.arg not in known for kw in call.keywords):
        return None
    values = {kw.arg: kw.value for kw in call.keywords}
    if len(values) == len(call.keywords):
        return values


def data_initializer(path, node, fields):
    """Python keeps declaration order within each group of constructor slots."""
    parameters = [f.parameter for f in fields.values() if f.parameter is not None]
    parameters.sort(key=lambda p: p["kind"] == "KEYWORD_ONLY")
    parts = []
    keyword_only = optional = False
    for param in parameters:
        if param["kind"] == "KEYWORD_ONLY":
            if not keyword_only:
                keyword_only = True
                parts.append("*")
        elif param.get("optional"):
            optional = True
        elif optional:
            # A positional field cannot follow a default without a default.
            return None
        parts.append(param["label"])
    signature = "(" + ", ".join(parts) + ") -> None"
    shape = call_shape(signature, parameters, "None", known=True)
    shape.update(name="__init__", kind="function", binding="instance", source=path,
                 line=node.lineno - 1)
    return shape


class Declarations:
    def __init__(self, path, required, origin=None):
        self.path = path
        self.nodes = source_index(path, required, declarations=True)
        # A sibling re-export is displayed in the package's namespace, but
        # its methods and nested types still use the sibling's own classes.
        self.names = self.nodes.imports.copy()
        self.aliases = {}
        self.variables = set()
        self.dependencies = set()
        self.dataclasses = {}
        self.records = {}
        self.record_bases = {}
        self.result_stubs = {}
        self.result_hints = None
        self.loaded_base = None
        self.truncated = len(self.nodes.relative) > 256
        for name, group in self.nodes.items():
            if not isinstance(name, str):
                continue
            node = group[-1]
            if origin and isinstance(node, ast.ClassDef):
                self.names[name] = f"{origin}.{name}"
            if (isinstance(node, getattr(ast, "TypeAlias", ()))
                    or isinstance(node, ast.AnnAssign)
                    and spelling(node.annotation).split(".")[-1] == "TypeAlias"
                    or isinstance(node, ast.Assign) and name[:1].isupper()
                    and isinstance(node.value, (ast.Name, ast.Attribute, ast.Subscript))):
                params = [p.name for p in getattr(node, "type_params", ())]
                self.aliases[name] = node.value, params, None
            elif isinstance(node, ast.Assign) and isinstance(node.value, ast.Call):
                factory = spelling(node.value.func)
                if self.nodes.imports.get(factory, factory).split(".")[-1] == "TypeVar":
                    self.variables.add(name)

    def annotation(self, node, owner=None):
        """Expand statically known aliases for inference. Keep source labels for display."""
        if not self.aliases and not self.names:
            return spelling(node)
        local = self.nodes.class_scope.get(owner, ())
        generics = {p.name for p in getattr(owner, "type_params", ())}

        def lookup(name, scope, nested):
            root, dot, tail = name.partition(".")
            if not nested and (root in local or root in generics):
                return name, None
            path = scope.names.get(root)
            if path and all(part.isidentifier() for part in name.split(".")):
                return path + dot + tail, None
            return name, scope.aliases.get(name)

        return expand_annotation(node, lookup, self)

    def imported(self, expr, owner=None):
        """Require a proven import for decorators, field helpers and markers."""
        suffix = ""
        if isinstance(expr, ast.Attribute):
            suffix = "." + expr.attr
            expr = expr.value
        names = self.nodes.bindings
        if (not isinstance(expr, ast.Name) or "*" in names
                or expr.id in self.nodes.class_scope.get(owner, ())):
            return None
        if expr.id not in names and expr.id in ("property", "object", "tuple"):
            return "builtins." + expr.id + suffix
        target = names.get(expr.id)
        return target + suffix if target else None

    def typing_form(self, expression):
        module, _, name = (self.imported(expression) or "").rpartition(".")
        if module in ("typing", "typing_extensions") and not local_module(module):
            return name

    def record(self, name, depth=0):
        if name in self.records:
            return self.records[name]
        group = self.nodes.get(name, ())
        if depth >= 24 or len(group) != 1:
            return None
        # A malformed inheritance cycle is not evidence of a record.
        self.records[name] = None
        node = group[0]
        if isinstance(node, ast.Assign):
            result = self.functional_record(node)
        elif (isinstance(node, ast.ClassDef) and name in self.nodes.classes
              and 1 <= len(node.bases) <= 16
              and all(self.typing_form(decorator) == "final" for decorator in node.decorator_list)):
            result = self.class_record(node, depth)
        else:
            return None
        self.records[name] = result
        return result

    def record_field(self, name, annotation, node, mapping, total=None):
        field = {"name": name, "returns": self.annotation(annotation, node) or "Any",
                 "source": self.path, "line": node.lineno - 1}
        return mapping_field(field, total) if mapping else field

    def functional_record(self, node):
        call = node.value
        if (len(node.targets) != 1 or not isinstance(node.targets[0], ast.Name)
                or not isinstance(call, ast.Call)):
            return None
        form = self.typing_form(call.func)
        if form not in ("TypedDict", "NamedTuple"):
            return None
        mapping = form == "TypedDict"
        unknown = Record(True, {}) if mapping else None
        if (len(call.args) != 2 or not isinstance(call.args[0], ast.Constant)
                or type(call.args[0].value) is not str):
            return unknown
        body = call.args[1]
        raw = []
        if mapping and isinstance(body, ast.Dict):
            raw = zip(body.keys, body.values)
        elif not mapping and isinstance(body, (ast.List, ast.Tuple)) and not call.keywords:
            for pair in body.elts:
                if not isinstance(pair, (ast.List, ast.Tuple)) or len(pair.elts) != 2:
                    return None
                raw.append(pair.elts)
        else:
            return unknown
        fields = {}
        total = self.total(call)
        for key, annotation in raw:
            if (not isinstance(key, ast.Constant) or type(key.value) is not str
                    or len(key.value) > 512 or key.value in fields or len(fields) >= 256
                    or not mapping and not public(key.value)):
                return unknown
            fields[key.value] = self.record_field(key.value, annotation, key, mapping, total)
        return Record(mapping, fields)

    @staticmethod
    def total(node):
        total = True
        for option in node.keywords:
            if option.arg == "total":
                if not isinstance(option.value, ast.Constant) or type(option.value.value) is not bool:
                    return None
                total = option.value.value
            elif option.arg not in ("closed", "extra_items"):
                return None
        return total

    def class_record(self, node, depth):
        """Only imports with a proven origin can create a record layout."""
        mapping = None
        fields = {}
        for base in node.bases:
            root = base.value if isinstance(base, ast.Subscript) else base
            form = self.typing_form(root)
            if form == "Generic" and isinstance(base, ast.Subscript):
                continue
            if form in ("NamedTuple", "TypedDict") and root is base:
                if mapping is not None:
                    return None
                mapping = form == "TypedDict"
                continue
            if not isinstance(root, ast.Name) or mapping is False:
                return None
            parent = self.record_bases.get(root.id)
            if not parent and self.loaded_base and root.id in self.nodes.reexports:
                parent = self.loaded_base(root.id, self.nodes.reexports[root.id])
            origin, original = parent or (self, root.id)
            inherited = origin.record(original, depth + 1)
            if not inherited or not inherited.mapping:
                return None
            mapping = True
            if fields.keys() & inherited.fields.keys() or len(fields) + len(inherited.fields) > 256:
                return Record(True, {})
            params = stub_generics(origin.nodes[original], origin.nodes.imports)
            args = []
            if isinstance(base, ast.Subscript):
                values = base.slice.elts if isinstance(base.slice, ast.Tuple) else [base.slice]
                if len(values) == len(params) <= 32:
                    args = [self.annotation(arg, node) for arg in values]
            fields.update(bound_fields(inherited.fields, params, args))
        if mapping is None or (node.keywords and not mapping):
            return None
        total = self.total(node)
        project = True
        optional = False
        seen = set()
        for field in node.body:
            if isinstance(field, ast.Pass) or (
                    isinstance(field, ast.Expr) and isinstance(field.value, ast.Constant)):
                continue
            key = declared_name(field)
            if not mapping and isinstance(field, (*FUNCTIONS, ast.Assign)):
                # Methods and unannotated class constants do not create slots.
                if isinstance(field, ast.Assign):
                    if len(field.targets) != 1 or not isinstance(field.targets[0], ast.Name):
                        return None
                    key = field.targets[0].id
                if key in fields or key in ("__init__", "__new__", "__getattribute__", "__signature__",
                                             "__slots__", "_fields", "_field_defaults", "__annotations__"):
                    return None
                project &= key not in TUPLE_PROTOCOLS
                seen.add(key)
                continue
            if (not isinstance(field, ast.AnnAssign) or not key or key in seen or len(key) > 512
                    or len(fields) >= 256 or not mapping and key.startswith("_")):
                return Record(True, {}) if mapping else None
            seen.add(key)
            if mapping and key.startswith("__") and not key.endswith("__") and node.name.strip("_"):
                key = "_" + node.name.lstrip("_") + key
            info = self.record_field(key, field.annotation, field, mapping, total)
            if not mapping:
                if field.value is not None:
                    info["optional"] = optional = True
                elif optional:
                    return None
            fields[key] = info
        return Record(mapping, fields, project)

    def tuple_base(self, name):
        record = self.record(name)
        if record:
            return record.slots()
        group = self.nodes.get(name, ())
        if name not in self.nodes.classes or len(group) != 1 or not isinstance(group[0], ast.ClassDef):
            return None
        node = group[0]
        if len(node.bases) != 1 or not isinstance(node.bases[0], ast.Subscript):
            return None
        base = node.bases[0]
        if (self.imported(base.value) not in ("builtins.tuple", "typing.Tuple", "typing_extensions.Tuple")
                or node.keywords or node.decorator_list
                or not TUPLE_PROTOCOLS.isdisjoint(scope_bindings(node.body))):
            return None
        return tuple_result(self.annotation(base, node))

    def data_field(self, field, kw_only, slots, inherited):
        name = field.target.id
        if name.startswith("__"):
            return None  # Private name mangling and special attributes.
        annotation = field.annotation
        head = annotation.value if isinstance(annotation, ast.Subscript) else annotation
        marker = self.imported(head, field)
        if marker == "dataclasses.KW_ONLY":
            return DataField("marker", None, False)
        if marker in ("typing.ClassVar", "typing_extensions.ClassVar"):
            return DataField("class", None, False)
        category = "field"
        if marker == "dataclasses.InitVar":
            category = "init"
            annotation = annotation.slice if isinstance(annotation, ast.Subscript) else None

        value = field.value
        init = True
        if isinstance(value, ast.Call):
            if self.imported(value.func, field) != "dataclasses.field":
                return None
            opts = data_options(value, {"default", "default_factory", "init", "kw_only",
                                        "repr", "compare", "hash", "metadata", "doc"})
            if opts is None or any(not isinstance(opts[k], ast.Constant)
                                   or type(opts[k].value) is not bool
                                   for k in ("init", "kw_only") if k in opts):
                return None
            if "init" in opts:
                init = opts["init"].value
            if "kw_only" in opts:
                kw_only = opts["kw_only"].value
            defaults = [k for k in ("default", "default_factory") if k in opts
                        and self.imported(opts[k], field) != "dataclasses.MISSING"]
            if len(defaults) > 1:
                return None
            optional = bool(defaults)
            class_default = "default" in defaults
        elif value is None:
            # An override can inherit an ordinary class default. A slot or
            # default_factory doesn't leave a class default for getattr.
            optional = class_default = bool(inherited and inherited.class_default)
        elif self.imported(value, field) == "dataclasses.MISSING":
            optional = class_default = False
        elif isinstance(value, (ast.Constant, ast.Tuple)) or (
                isinstance(value, ast.UnaryOp) and isinstance(value.operand, ast.Constant)):
            optional = class_default = True
        else:
            return None  # A descriptor or an opaque alias of field().

        parameter = None
        if init:
            label = f"{name}: {spelling(field.annotation)}" + ("=..." if optional else "")
            parameter = {"name": name, "label": label[:256],
                         "kind": "KEYWORD_ONLY" if kw_only else "POSITIONAL_OR_KEYWORD",
                         "annotation": self.annotation(annotation, field) if annotation else "any"}
            if optional:
                parameter["optional"] = True
        return DataField(category, parameter, class_default and not slots)

    def dataclass(self, name, depth=0):
        """Follow only ordinary, single-base dataclasses in the same file."""
        if name in self.dataclasses:
            return self.dataclasses[name]
        group = self.nodes.get(name, ())
        if (depth >= 24 or name not in self.nodes.classes or len(group) != 1
                or not isinstance(group[0], ast.ClassDef)):
            return None
        node = group[0]
        if len(node.decorator_list) != 1 or node.keywords:
            return None
        decorator = node.decorator_list[0]
        head = decorator.func if isinstance(decorator, ast.Call) else decorator
        if self.imported(head) != "dataclasses.dataclass" or local_module("dataclasses"):
            return None
        flags = {}
        if isinstance(decorator, ast.Call):
            opts = data_options(decorator, {"init", "repr", "eq", "order", "unsafe_hash", "frozen",
                                            "match_args", "kw_only", "slots", "weakref_slot"})
            if opts is None or any(not isinstance(v, ast.Constant) or type(v.value) is not bool
                                   for v in opts.values()):
                return None
            flags = {k: v.value for k, v in opts.items()}
            if ((flags.get("weakref_slot") and not flags.get("slots"))
                    or (flags.get("order") and not flags.get("eq", True))):
                return None
        frozen = flags.get("frozen", False)
        base = None
        for parent in node.bases:
            root = parent.value if isinstance(parent, ast.Subscript) else parent
            if self.imported(parent) == "builtins.object" or self.imported(root) == "typing.Generic":
                continue
            if base or not isinstance(parent, ast.Name):
                return None
            base = self.dataclass(parent.id, depth + 1)
            if not base or frozen != base.frozen:
                return None

        fields = dict(base.fields) if base else {}
        kw_only = flags.get("kw_only", False)
        marker = explicit = False
        seen = set()
        for item in node.body:
            if isinstance(item, ast.Pass) or (
                    isinstance(item, ast.Expr) and isinstance(item.value, ast.Constant)):
                continue
            if (isinstance(item, ast.Assign) and isinstance(item.value, ast.Constant)
                    and len(item.targets) == 1 and isinstance(item.targets[0], ast.Name)):
                key = item.targets[0].id
                if key.startswith("__") or key in fields or key in seen:
                    return None
                seen.add(key)
                continue
            key = declared_name(item)
            if (key in ("__new__", "__signature__", "__init_subclass__", "__annotations__")
                    or frozen and key in ("__setattr__", "__delattr__")):
                return None
            if isinstance(item, FUNCTIONS):
                explicit |= key == "__init__"
                if key in fields:
                    return None
                continue
            if not isinstance(item, ast.AnnAssign) or not key or key in seen:
                return None
            seen.add(key)
            spec = self.data_field(item, kw_only, flags.get("slots", False), fields.get(key))
            if not spec:
                return None
            if spec.category == "marker":
                if marker:
                    return None
                marker = kw_only = True
            fields[key] = spec
            if len(fields) > 256:
                return None
        initializer = None
        if not explicit:
            if flags.get("init", True):
                initializer = data_initializer(self.path, node, fields)
                if initializer is None:
                    return None
            elif base:
                initializer = base.initializer
        result = DataClass(fields, frozen, initializer)
        self.dataclasses[name] = result
        return result

    def describe(self, name, group, member=False):
        node = group[-1]
        info = {"name": name, "source": self.path, "line": node.lineno - 1}
        if not member and name in self.aliases:
            info.update(kind="value", readonly=True)
            if isinstance(node, ast.Assign) and isinstance(node.value, ast.Name):
                info["returns"] = "type[" + self.annotation(node.value) + "]"
            return info
        record = None if member else self.record(name)
        if record:
            info["kind"] = "class"
            record.describe(info)
            if isinstance(node, ast.ClassDef):
                record_generics(info, stub_generics(group, self.nodes.imports), group, self.nodes)
                doc = (ast.get_docstring(node, clean=False) or "")[:4096]
                if doc:
                    info["doc"] = inspect.cleandoc(doc)
            return info
        if isinstance(node, ast.AnnAssign):
            info.update(kind="value", returns=self.annotation(node.annotation, node))
            return info
        if isinstance(node, ast.Assign):
            if type(getattr(node.value, "value", None)) in (int, float, str, bool):
                info.update(kind="value", returns=type(node.value.value).__name__)
                return info
            return None
        if not isinstance(node, (*FUNCTIONS, ast.ClassDef)):
            return None
        doc = (ast.get_docstring(node, clean=False) or "")[:1024 if member else 4096]
        if doc:
            info["doc"] = inspect.cleandoc(doc)
        if isinstance(node, ast.ClassDef):
            info["kind"] = "class"
            record_generics(info, stub_generics(group, self.nodes.imports), group, self.nodes)
            slots = self.tuple_base(name)
            if slots:
                info["tuple_base"] = slots
            return info
        functions = [n for n in group if isinstance(n, FUNCTIONS)]
        getter = next((n for n in functions if "property" in decorators(n)), None)
        if member and getter:
            plain = (len(getter.decorator_list) == 1
                     and self.imported(getter.decorator_list[0], getter) == "builtins.property")
            info.update(kind="value", returns=self.annotation(getter.returns, getter) or "any",
                        line=getter.lineno - 1,
                        readonly=plain and not any("setter" in decorators(n) for n in functions))
            if coroutine_definition(getter):
                async_property(info)
            return info
        overloads = [n for n in functions if "overload" in decorators(n)]
        self.truncated |= len(overloads) > MAX_OVERLOADS
        variants = overloads or [node]
        binding = decorators(variants[0])
        info["kind"] = "function"
        if member:
            info["binding"] = ("static" if "staticmethod" in binding else
                               "class" if "classmethod" in binding else "instance")
        bound = member and info["binding"] != "static"
        shapes = []
        for fn in variants[:MAX_OVERLOADS]:
            shape = ast_signature(fn, bound, functools.partial(self.annotation, owner=fn))
            describe_parameters(shape, doc)
            if decorators(fn) - {"staticmethod", "classmethod", "overload", "final", "abstractmethod"}:
                shape.pop("signature_known", None)
                shape["signature_hint_only"] = True
            if self.result_hints:
                self.result_hints.attach(shape, fn, self)
            shapes.append(shape)
        info.update(shapes[0])
        if (not overloads and not info.get("returns") and not info.get("async")
                and not info.get("signature_hint_only") and "->" in doc[:512]):
            hint = doc_signature(doc, bound, name)
            if hint.get("return_hint_only"):
                # A docstring can use the same imported aliases as a real
                # annotation. Resolve them in the declaring module.
                result = self.annotation(ast.parse(hint["returns"], mode="eval").body, node)
                result = tuple_result(result, doc=True)
                if result:
                    info.update(returns=result, return_hint_only=True)
        if overloads:
            info["overloads"] = shapes
            info.pop("signature_known", None)
            info.pop("tuple_hint", None)
            info.pop("_tuple_candidate", None)
            if len({alt.get("returns") for alt in shapes}) > 1:
                info.pop("returns", None)
        # For Batch(Generic[T]).visit(f: Callable[[T], R]) -> R, T comes
        # from the receiver and R is inferred from this particular callback.
        generics = []
        for fn, shape in zip(variants, shapes):
            generics.extend(p.name for p in getattr(fn, "type_params", ()) if p.name not in generics)
            if self.variables:
                local = self.nodes.class_scope.get(fn, ())
                for token in annotation_names(shape):
                    if token in self.variables and token not in local and token not in generics:
                        generics.append(token)
        if generics:
            record_generics(info, generics, variants, self.nodes)
        return info

    def related(self, module):
        """Follow one hop of explicit relative imports within the same package."""
        directory, filename = os.path.split(self.path)
        package = module if filename.startswith("__init__.") else module.rpartition(".")[0]
        if not package:
            return
        names = getattr(self.nodes.get("__all__", [None])[-1], "value", None)
        exports = {n.value for n in getattr(names, "elts", ())
                   if isinstance(n, ast.Constant) and isinstance(n.value, str)}
        candidates = {}
        loaded = {}
        for origin, original, visible, explicit in self.nodes.relative[:256]:
            if not public(visible) or visible in self.nodes:
                continue
            sibling = origin or original
            if sibling not in candidates:
                if len(candidates) == 16:
                    self.truncated = True
                    break
                base = os.path.join(directory, *sibling.split("."))
                roots = [os.path.join(base, "__init__"), base]
                paths = [root + ext for ext in (".pyi", ".py") for root in roots]
                self.dependencies.update(paths)
                candidates[sibling] = next((p for p in paths if os.path.isfile(p)), None)
            path = candidates[sibling]
            if not path:
                continue
            private = self.path.endswith(".pyi") and not explicit and visible not in exports
            if not origin:
                # A fully qualified return may name a tuple declared by this
                # exact sibling. Never search for a file named by an annotation.
                if local_result_stub(path, directory, package):
                    qualified = f"{package}.{sibling}"
                    self.result_stubs[qualified] = qualified, path
                    if self.nodes.bindings.get(visible) == "." + sibling:
                        self.result_stubs[visible] = qualified, path
                # A submodule reference goes through the normal request
                # budget, only if the U buffer actually uses its members.
                if not private and (path.endswith(".pyi") or self.path.endswith(".py")):
                    yield {"name": visible, "kind": "module", "module": f"{package}.{sibling}",
                           "source": path, "line": 0}, None, None
                continue
            if path not in loaded:
                loaded[path] = Declarations(path, False, f"{package}.{sibling}")
            other = loaded[path]
            if original not in other.nodes:
                continue
            if original in other.aliases:
                # A relative re-export's annotation belongs to the sibling
                # file, which may use the same short name for a different module.
                body, params, _ = other.aliases[original]
                self.aliases[visible] = body, params, other
            item = other.describe(original, other.nodes[original])
            if item:
                item["name"] = visible
                item["private"] = private
                origin_path = self.nodes.reexports.get(visible)
                if item["kind"] == "class" and origin_path:
                    item["qualified"] = package + origin_path
                    if item.get("typed_dict"):
                        self.record_bases[visible] = other, original
                yield item, other, original

    def items(self):
        for name, group in self.nodes.items():
            if public(name) and name not in self.variables:
                item = self.describe(name, group)
                if item:
                    yield item

    def members(self, name):
        record = self.record(name)
        if record and record.mapping:
            return
        fields = class_nodes(self.nodes, name)
        if record:
            yield from record.members()
            for key in record.fields:
                fields.pop(key, None)
        data = self.dataclass(name)
        if data and data.initializer:
            fields.pop("__init__", None)
            yield data.initializer
        for init in fields.get("__init__", ()):
            for key, typ, line in constructor_fields(init):
                if key not in fields:
                    yield {"name": key, "kind": "value", "source": self.path, "line": line,
                           "returns": self.annotation(typ, init) or "any"}
        for key, group in fields.items():
            if public(key) or key in PROTOCOLS:
                item = self.describe(key, group, True)
                if item:
                    if data and key in data.fields:
                        category = data.fields[key].category
                        if category in ("marker", "init"):
                            continue
                        if category == "field" and data.frozen:
                            item["readonly"] = True
                    yield item


def local_result_stub(path, directory, package):
    """Allow aliases above the selected directory, never at or below it."""
    if not path.endswith(".pyi") or not os.path.isabs(path) or os.path.normpath(path) != path:
        return False
    # The worker changes to the selected directory. getcwd() can resolve
    # its ancestors (e.g. macOS /var), but the stub argument retains them.
    root = directory
    for _ in package.split("."):
        root = os.path.dirname(root)
    parent, name = os.path.split(root)
    selected = os.path.join(os.path.realpath(parent), name)
    return (selected == os.getcwd()
            and os.path.realpath(path) == os.path.join(selected, os.path.relpath(path, root)))


class StaticTupleHints:
    """Resolve direct sibling returns while each signature's scope is known."""

    def __init__(self, overlay):
        self.overlay = overlay
        self.files = {}
        self.results = {}

    def attach(self, shape, fn, declarations):
        if not shape.get("signature_known") or shape.get("async"):
            return
        reference, _, name = shape.get("returns", "").rpartition(".")
        if reference not in declarations.result_stubs or not public(name):
            return
        module, stub = declarations.result_stubs[reference]
        root = reference.partition(".")[0]
        nodes = declarations.nodes
        shadowed = ("*" in nodes.bindings or root in nodes.class_scope.get(fn, ())
                    or any(p.name == root for p in getattr(fn, "type_params", ()))
                    or reference == module and nodes.bindings.get(root, root) != root)
        if shadowed and reference != module:
            return
        path = f"{module}.{name}"
        if len(path) > 512:
            return
        if path not in self.results:
            if len(self.results) >= 256:
                return
            if module not in self.files:
                self.files[module] = Declarations(stub, False, module)
            file = self.files[module]
            slots = file.tuple_base(name)
            self.results[path] = slots and TupleHints.describe_result(
                module, name, file, slots, file.record(name))
        if result := self.results[path]:
            # A different signature may publish the same qualified path.
            # A shadowed spelling must not acquire those fields indirectly.
            # Preserve the original annotation in the display signature.
            if shadowed:
                shape["returns"] = "Any"
            elif self.overlay:
                if reference != module:
                    # Keep the alias until the same live callable, layout
                    # and descriptors corroborate this sibling declaration.
                    shape["_tuple_candidate"] = path, result["tuple_base"]
            else:
                shape.update(returns=path, tuple_hint=result["tuple_base"])


def declaration_metadata(module, path, overlay=False):
    """Prefer stub declarations, filling gaps from adjacent annotated source."""
    files = [Declarations(path, True)]
    if path.endswith(".pyi"):
        base = os.path.abspath(os.path.join(*module.split(".")))
        for impl in (os.path.join(base, "__init__.py"), base + ".py"):
            if os.path.isfile(impl):
                files.append(Declarations(impl, False))
                break
    items = {}
    size = count = 0
    truncated = False
    imported = {}

    def add(item):
        nonlocal size, count
        members = len(item.get("typed_dict_keys", ())) + len(item.get("members", ()))
        if len(items) >= MAX_ITEMS or size >= MAX_BYTES or count + members > MAX_MEMBERS:
            return False
        items[item["name"]] = item
        size += len(json.dumps(item))
        count += members
        return True

    for item, other, original in files[0].related(module):
        if not add(item):
            truncated = True
            break
        if item["kind"] == "class":
            imported[item["name"]] = (other, original)
    # An overlay must still prove the runtime descriptor identities.
    if files[0].result_stubs:
        files[0].result_hints = StaticTupleHints(overlay)
    for file in files:
        for item in file.items():
            if item["name"] not in items and not add(item):
                truncated = True
                break
    for name, item in items.items():
        if item["kind"] != "class" or item.get("typed_dict"):
            continue
        members = {}
        owners = [imported[name]] if name in imported else [(file, name) for file in files]
        for file, original in owners:
            if count >= MAX_MEMBERS or size >= MAX_BYTES:
                truncated = True
                break
            for child in file.members(original):
                if count >= MAX_MEMBERS or size >= MAX_BYTES:
                    truncated = True
                    break
                if child["name"] not in members:
                    members[child["name"]] = child
                    count += 1
                    size += len(json.dumps(child))
        item["members"] = list(members.values())
        init = members.get("__init__")
        if init and init["kind"] == "function" and not item.get("named_tuple"):
            for key in ("parameters", "signature", "signature_known", "overloads",
                        "signature_hint_only", "parameters_truncated"):
                if key in init:
                    item[key] = init[key]
            item["signature"] = item["signature"].removesuffix(" -> None")
            size += len(json.dumps(item["parameters"]))
    data = {"source": path, "module": module, "items": list(items.values()),
            "truncated": truncated or any(f.truncated for f in files),
            "dependencies": sorted(files[0].dependencies), "declarations": True}
    if not overlay and (hints := files[0].result_hints):
        return include_tuple_results(data, hints.results, count, size)
    return data


def overlay_tuple_hints(item, prior, results):
    # Preserve only projections proven for the exact same nominal result.
    if item["kind"] != "function" or prior["kind"] != "function":
        return
    hints = {s["returns"]: s["tuple_hint"] for s in [prior, *prior.get("overloads", ())]
             if s.get("tuple_hint")}
    for shape in [item, *item.get("overloads", ())]:
        if shape.get("async") or shape.get("return_hint_only"):
            continue
        if candidate := shape.get("_tuple_candidate"):
            path, slots = candidate
            if hints.get(path) != slots or results.get(path, {}).get("tuple_base") != slots:
                continue
            shape["returns"] = path
        if slots := hints.get(shape.get("returns")):
            shape["tuple_hint"] = slots


def live_overlay(live, declarations):
    """Keep dynamic names and docs while retaining declared type information."""
    results = live.pop("tuple_results", {})
    existing = {item["name"]: item for item in live["items"]}
    for item in declarations["items"]:
        prior = existing.get(item["name"])
        if prior:
            overlay_tuple_hints(item, prior, results)
            for field in ("doc", "qualified", "instance_type"):
                if field in prior:
                    item.setdefault(field, prior[field])
            if item["kind"] == "class" and prior["kind"] == "class":
                if item.get("typed_dict") or prior.get("typed_dict"):
                    # Do not let implementation details turn dictionary keys
                    # back into attributes or a spurious constructor.
                    if item.get("typed_dict_keys") or not prior.get("typed_dict"):
                        existing[item["name"]] = item
                    continue
                if prior.get("named_tuple"):
                    # Unrecognized source factories and decorators must not
                    # erase a proven live layout or undo read-only fields.
                    if not item.get("named_tuple"):
                        continue
                    if not prior.get("tuple_base"):
                        item.pop("tuple_base", None)
                if not item.get("signature"):
                    for field in ("signature", "parameters", "overloads", "signature_known",
                                  "signature_hint_only", "parameters_truncated"):
                        if field in prior:
                            item[field] = prior[field]
                merged = {m["name"]: m for m in prior.get("members", ())}
                for member in item.get("members", ()):
                    if member["name"] in merged:
                        overlay_tuple_hints(member, merged[member["name"]], results)
                    merged[member["name"]] = member
                item["members"] = list(merged.values())
        existing[item["name"]] = item
    # Unmatched declarations also include aliases, including stub-only
    # methods and overloads. No unresolved candidate belongs in the reply.
    for shape in call_shapes(declarations["items"]):
        shape.pop("_tuple_candidate", None)
    live["items"] = []
    live["truncated"] |= declarations["truncated"]
    live["dependencies"] = list(dict.fromkeys(declarations["dependencies"] + live["dependencies"]))[:64]
    count = size = 0
    for item in existing.values():
        count += len(item.get("members", ())) + len(item.get("typed_dict_keys", ()))
        size += len(json.dumps(item))
        if count > MAX_MEMBERS or size > MAX_BYTES or len(live["items"]) >= MAX_ITEMS:
            live["truncated"] = True
            break
        live["items"].append(item)
    return include_tuple_results(live, results, count, size)


def live_module(requested):
    attribute = False
    try:
        module = importlib.import_module(requested)
    except ModuleNotFoundError as missing:
        parent, _, attr = requested.rpartition(".")
        if not parent or missing.name != requested:
            raise
        module = importlib.import_module(parent)
        if not hasattr(module, attr):
            raise missing
        attribute = True
    result = collect(module)
    result["module"] = module.__name__
    result["attribute"] = attribute
    return result


try:
    requested = sys.argv[1]
    if len(sys.argv) == 5 and sys.argv[2] in ("--declarations", "--overlay"):
        mode, module, path = sys.argv[2:]
        del sys.argv[2:]
        declared = declaration_metadata(module, path, overlay=mode == "--overlay")
        if mode == "--overlay":
            result = live_overlay(live_module(requested), declared)
        else:
            result = declared
            result["attribute"] = requested != module
            if result["attribute"] and not any(
                    item["name"] == requested.rsplit(".", 1)[-1] and not item.get("private")
                    for item in result["items"]):
                raise AttributeError(f"{requested} has no declaration")
    else:
        result = live_module(requested)
except BaseException as error:
    print(f"{type(error).__name__}: {error}", file=sys.stderr)
    sys.exit(1)
response.write(json.dumps(result, separators=(",", ":")).encode("ascii"))
response.close()
