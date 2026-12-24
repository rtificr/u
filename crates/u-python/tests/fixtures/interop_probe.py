"""Small objects exercising Python protocols without third-party wheels."""


class Number:
    def __init__(self, n):
        self.n = n

    def __index__(self):
        raise AssertionError("unexpected integer conversion")

    def __float__(self):
        raise AssertionError("unexpected float conversion")

    def __mul__(self, right):
        return Number(self.n * right)

    def __rsub__(self, left):
        return Number(left - self.n)

    def __neg__(self):
        return Number(-self.n)

    def __eq__(self, other):
        return Number(42 if self.n == other else 0)

    def __bool__(self):
        return self.n != 0

    def __matmul__(self, other):
        return (self.n, other)

    def __getitem__(self, index):
        return repr(index)


class Registry:
    def __init__(self):
        self.held = None

    def remember(self, transform):
        self.held = transform

    def __contains__(self, transform):
        transform(2)
        return transform is self.held

    def __matmul__(self, transform):
        return transform, transform(21)

    def __rmatmul__(self, transform):
        return transform(7)


handlers = Registry()


class CallbackIndex:
    def __init__(self):
        self.value = 20

    def __getitem__(self, index):
        if isinstance(index, tuple):
            callback, offset = index
            return callback(self.value) + offset
        return index(self.value)

    def __setitem__(self, index, value):
        self.value = value


# A module attribute has no originating U call to provide its callback owner.
callback_index = CallbackIndex()


class NestedReceiver:
    def __init__(self):
        self.reads = 0
        self.payload = [{"count": 3, "row": [1, 2, 3]}]

    @property
    def groups(self):
        self.reads += 1
        return self.payload

    def __getitem__(self, selector):
        return self.payload[selector()]


class DerivedInt(int):
    def answer(self):
        return int(self)


def cycle():
    x = []
    x.append(x)
    return x


def aliases():
    inner = []
    return [inner, inner]


def repeated_records():
    row = ("mic", 0)
    return [row, row, ("screen", 1)]


def shared_batch():
    cell = {"label": [4]}
    return {"batch": (cell, cell)}


def typed_failure(function):
    row = ("screen", 0)
    sample = ("private-sample", Number(2))
    return function([row, row, sample])


def hidden_size():
    # Two distinct lists, over a million values after expansion.
    return [[0] * 1000] * 1000


def graph_survived(x):
    return x[0] is x[-1]


def deep():
    x = 42
    for _ in range(1024):
        x = [x]
    return x


def depth(x):
    n = 0
    while isinstance(x, list):
        n += 1
        x = x[0]
    return n


def identity(x):
    return x


def bad_keys():
    return {(2, 3): 42}


def call_twice(f):
    return f(value=3) + f(value=4)


def call_on_worker(f):
    from concurrent.futures import ThreadPoolExecutor
    with ThreadPoolExecutor(1) as threads:
        return threads.submit(f, 5).result(timeout=4)


def inspect_callback_metadata(f, instance):
    import copy
    import inspect
    import pickle

    attributes = vars(f)
    assert attributes is f.__dict__ and not attributes
    f._registered = True
    f.tags = tags = []
    assert attributes == {"_registered": True, "tags": tags}
    assert "tags" in dir(f) and f.tags is tags
    attributes.update(tags=instance)
    assert f.tags is instance
    del f.tags
    assert "tags" not in attributes and not hasattr(f, "tags")
    for edit in (lambda: setattr(f, "__name__", "fake"),
                 lambda: delattr(f, "missing"),
                 lambda: setattr(instance, "undeclared", 0)):
        try:
            edit()
        except AttributeError:
            pass
        else:
            raise AssertionError("invalid callback or instance edit")
    attributes.update(__signature__=0, __name__="fake")
    assert f.__name__ == "score" and list(inspect.signature(f).parameters) == ["x"]
    assert copy.copy(f) is copy.deepcopy([f])[0] is f
    try:
        pickle.dumps(f)
    except (pickle.PicklingError, TypeError):
        pass
    else:
        raise AssertionError("unexpected serialization of a live U callback")
    return f


def callback_cycle(f):
    import weakref
    f.cycle = [f]
    return weakref.ref(f)


def inspect_callback_on_worker(f):
    import copy
    from concurrent.futures import ThreadPoolExecutor

    f.tag = 1
    with ThreadPoolExecutor(1) as pool:
        for operation in (lambda: f.tag, lambda: setattr(f, "tag", 2),
                          lambda: vars(f), lambda: copy.deepcopy(f)):
            try:
                pool.submit(operation).result(timeout=4)
            except RuntimeError as error:
                assert "owning interpreter thread" in str(error)
            else:
                raise AssertionError("unexpected cross-thread callback access")
    return f.tag


def fails():
    raise ValueError("bad argument from probe")


def as_keyword(**kwargs):
    return kwargs["class"]


class Context:
    def __init__(self):
        self.closed = False

    def __enter__(self):
        return 41

    def __exit__(self, *_):
        self.closed = True


def consume_dataset(dataset):
    dataset.last = dataset[1]
    return len(dataset), dataset.last, dataset.scale(7)


class FrameAware:
    def __setitem__(self, key, value):
        import sys
        assert any(obj is self for obj in sys._getframe(1).f_locals.values())
        self.result = key + value


def consume_callable_dataset(dataset):
    assert callable(dataset)
    assert list(dataset) == [2, 3]
    dataset[0] = 21
    return len(dataset), dataset(dataset[0]), dataset

def signature_of(value):
    import inspect
    return value.__name__, str(inspect.signature(value))


def mutate_through_callback(function):
    original = [1]
    result = function(original, other=original)
    return result is original, original


def raise_error(error):
    raise error


def checked_exception(callback):
    import traceback
    original = LookupError("missing")
    try:
        callback(original)
    except LookupError as error:
        names = [frame.name for frame in traceback.extract_tb(error.__traceback__)]
        return error is original and "raise_error" in names
    raise AssertionError("expected original LookupError")


class Watching:
    """Observe identity, traceback, active exception and exit order."""

    def __init__(self, suppress=False, fails=False):
        self.suppress = suppress
        self.fails = fails
        self.seen = []

    def __enter__(self):
        return self

    def __exit__(self, kind, error, tb):
        import sys
        assert kind is (None if error is None else type(error))
        assert sys.exc_info()[1] is error
        if error is not None:
            assert tb is error.__traceback__
        self.seen.append(error)
        if self.fails:
            raise ValueError("during exit")
        return self.suppress


class KeywordMap:
    def __init__(self):
        self.shared = [2]

    def keys(self):
        return iter(["second", "first"])

    def __getitem__(self, key):
        return self.shared


def keyword_aliases(**kwargs):
    kwargs["second"].append(4)
    return list(kwargs), kwargs["second"] is kwargs["first"]


class Registration:
    def register(self, *items):
        import weakref
        self.held = items
        self.refs = [weakref.ref(item) for item in items]

    def unregister(self, *items):
        previous, self.held = self.held, ()
        return len(previous) == len(items) and all(a is b for a, b in zip(previous, items))

    def fail(self):
        import weakref
        payload = Registration()
        self.refs = [weakref.ref(payload)]
        raise ValueError("release the traceback")

    def expired(self):
        import gc
        gc.collect()
        return all(ref() is None for ref in self.refs)


class ShadowedNext:
    def __init__(self):
        self.source = iter([20, 22])
        self.__next__ = fails

    def __iter__(self):
        return self

    def __next__(self):
        return next(self.source)


class TypedFloat(float):
    def __float__(self):
        raise AssertionError("unexpected __float__")


class TypedInt(int):
    def __int__(self):
        raise AssertionError("unexpected __int__")

    def __index__(self):
        raise AssertionError("unexpected __index__")


class TypedString(str):
    def __str__(self):
        raise AssertionError("unexpected __str__")


def bind_variadic(function):
    import inspect

    p = inspect.Parameter
    signature = inspect.signature(function)
    params = signature.parameters
    assert list(params) == ["x", "y", "values", "scale", "bias", "notes"]
    assert [param.kind for param in params.values()] == [
        p.POSITIONAL_ONLY, p.POSITIONAL_OR_KEYWORD, p.VAR_POSITIONAL,
        p.KEYWORD_ONLY, p.KEYWORD_ONLY, p.VAR_KEYWORD,
    ]
    assert params["y"].default is params["bias"].default is Ellipsis
    assert params["values"].annotation is int
    assert params["notes"].annotation is str
    assert signature.return_annotation is int
    bound = signature.bind(1, 2, 3, 4, scale=2, bias=5, x="extra", tag="v")
    assert bound.arguments["values"] == (3, 4)
    assert bound.arguments["notes"] == {"x": "extra", "tag": "v"}
    for args, kwargs in [
        ((1,), {}),                         # missing keyword-only argument
        ((1, 2), {"y": 3, "scale": 4}),      # duplicate positional or named
        ((), {"x": "extra", "scale": 2}),   # unsatisfied positional-only
    ]:
        for operation in (signature.bind, function):
            try:
                operation(*args, **kwargs)
            except (TypeError, RuntimeError):
                pass
            else:
                raise AssertionError(f"accepted invalid arguments {args}, {kwargs}")
    return function(*bound.args, **bound.kwargs), function(1, scale=3)


def forward_aliases(function):
    import inspect

    original = [1]

    def receive(items, /, **options):
        assert list(options) == ["value", "receiver", "items"]
        assert options["receiver"] is items is options["items"]
        items.append(options["value"])
        return items

    bound = inspect.signature(function).bind(
        receive, original, value=42, receiver=original, items=original,
    )
    result = function(*bound.args, **bound.kwargs)
    return result is original, original


def bind_methods(constructor, descriptor):
    import inspect

    p = inspect.Parameter
    init = inspect.signature(constructor)
    assert init.return_annotation == "Model"
    assert init.parameters["start"].kind == p.POSITIONAL_ONLY
    assert init.parameters["bias"].kind == p.KEYWORD_ONLY
    args = init.bind(2, bias=3)
    instance = constructor(*args.args, **args.kwargs)
    method = inspect.signature(instance.score)
    assert list(method.parameters) == ["x", "rest", "scale", "flags"]
    assert method.parameters["rest"].kind == p.VAR_POSITIONAL
    assert method.parameters["flags"].kind == p.VAR_KEYWORD
    assert method.parameters["flags"].annotation is bool
    assert method.return_annotation is int
    named = inspect.signature(descriptor)
    assert list(named.parameters) == ["factor"]
    assert named.parameters["factor"].kind == p.KEYWORD_ONLY
    params = named.bind(factor=7)
    return instance.score(1, 3, scale=2, enabled=True), descriptor(*params.args, **params.kwargs)


class CountingError(Exception):
    def __init__(self):
        self.renders = 0

    def __str__(self):
        self.renders += 1
        return "counted"


class BrokenError(Exception):
    def __init__(self):
        raise LookupError("exception constructor failed")

