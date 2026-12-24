//! Exercise the bridge with the optional packages in examples/requirements.txt.
//! A single owner thread keeps all CPython callbacks and autograd in one process.
use std::path::PathBuf;
use u_runtime::Interpreter;

#[test]
#[ignore = "requires the scientific example environment in VIRTUAL_ENV"]
fn optimization_vector_operations_and_autograd_hooks() {
    let root = PathBuf::from(std::env::var_os("VIRTUAL_ENV").expect("activate the example venv"));
    u_python::configure(None, Some(&root)).unwrap();
    let source = r#"
use builtins
use contextlib
use copy
use io
use numpy as np
use operator
use pandas as pd
use python
use scipy.optimize as opt
use torch
use torch.nn as nn
use torch.Tensor as TensorAlias

# Mixed precision and inference mode have separate thread-local state.
let matrix = torch.ones((4, 4), requires_grad: true)
with (
    torch.inference_mode(),
    torch.autocast(device_type: "cpu", dtype: torch.bfloat16),
) {
    let product = matrix @ matrix
    assert(torch.is_inference_mode_enabled() && !product.requires_grad)
    assert(product.dtype == torch.bfloat16 && product[0, 0].item() == 4.0)
}
assert(!torch.is_inference_mode_enabled() && torch.is_grad_enabled())
assert((matrix @ matrix).dtype == torch.float32)

# Retain autograd for abs. Explicit scalar conversions use Python protocols.
let delta = torch.tensor([-3.0,0.0,4.0], requires_grad:true)
let magnitude = abs(delta)
assert(magnitude.tolist()==[3.0,0.0,4.0])
magnitude.sum().backward()
assert(delta.grad.tolist()==[-1.0,0.0,1.0])
assert(int(torch.tensor(3.75))==3 && float(torch.tensor(0.125))==0.125)
assert(bool(np.bool_(true)) && int("ff",base:np.int64(16))==255)
assert(abs(np.array([-1,2,-3])).tolist()==[1,2,3])
let ambiguous=try {bool(delta); false} except builtins.RuntimeError {true}
assert(ambiguous)

# Explicit Python class contracts preserve object identity and accept actual
# subclasses. Repeated uses test the original import's cached class tokens.
fn classify(value: torch.Tensor) -> TensorAlias: value
fn parameter(value: torch.nn.Parameter) -> nn.Parameter: value
fn array(value: np.ndarray) -> np.ndarray: value
let weights = nn.Parameter(torch.tensor([2.0, 3.0]))
let a = np.array([2, 3])
assert(operator.is_(array(a), a))
assert(operator.is_(classify(parameter(weights)), weights))
let energy = (classify(weights) ** 2).sum()
energy.backward()
assert(weights.grad.tolist() == [4.0, 6.0])
let wrong_class = try { classify(a); false } except as error { true }
assert(wrong_class)
let plain_tensor = try { parameter(torch.tensor([1.0])); false } except as error { true }
assert(plain_tensor)

# curve_fit infers the count of unknowns from inspect.signature.
fn model(x: any, slope: any, offset: any) -> any: slope * x + offset
let fit = opt.curve_fit(model, [0, 1, 2, 3, 4], [3, 5, 7, 9, 11])
assert(np.allclose(fit[0], [2, 3]))

let x = np.array([[1, 2], [3, 4]])
let out = np.zeros_like(x)
assert(operator.is_(np.add(x, 1, out: out), out))
assert((out @ np.array([1, 2])).tolist() == [8, 14])
assert(out[out > 3].tolist() == [4, 5])
let mask = (x >= 2) & ~(x == 3)
assert(x[mask].tolist() == [2, 4])
assert(((mask | (x == 1)) ^ mask).tolist() == [[true,false],[false,false]])
assert(((1 << x) >> 1).tolist() == [[1, 2], [4, 8]])
assert((32 // x).tolist() == [[32,16],[10,8]])
assert(4 in x && 0 not in x)
let column = x[:,1]
let floor_view = x[:,1] // 2
assert(floor_view.tolist() == [1,2])
x[:,1] <<= 2
assert(column.tolist() == [8,16])
let last = out[..., -1]
assert(np.shares_memory(last, out))
out[..., -1] += 2
assert(last.tolist() == [5, 7])
out[...] = 0
assert(np.all(out == 0))
let cube = torch.arange(24)
    .reshape(2, 3, 4)
    .to(dtype: torch.float32)
assert(cube[..., -1].tolist() == [[3, 7, 11], [15, 19, 23]])
assert(cube[1, ..., (), ::2].size() == (3, 1, 2))
let ids = torch.arange(-4,5)
let evens = (ids & 1) == 0
let keep = evens & ~(ids < 0)
assert(ids[keep].tolist() == [0,2,4])
assert((ids // 2).tolist() == [-2,-2,-1,-1,0,0,1,1,2])
let bits = ids[keep] << 2
bits |= 1
assert(bits.tolist() == [1,9,17])
assert(-4 in ids && 9 not in ids)
let tagged = torch.tensor([-1.0, 2.0, 3.0, 6.0], requires_grad: true)
let selection = (tagged > 0) & (tagged < 4)
(tagged[selection] ** 2).sum().backward()
assert(tagged.grad.tolist() == [0.0, 4.0, 6.0, 0.0])
fn twice(value: int) -> int: value * 2
assert(pd.Series([3, 1, 4]).map(twice).tolist() == [6, 2, 8])

let frame = pd.DataFrame({"score": [2, 6, 9]})
fn high(df: any) -> any: df["score"] > 3
assert(frame[high]["score"].tolist() == [6, 9])
assert(frame.loc[high, "score"].tolist() == [6, 9])
frame.loc[high, "score"] += 1
assert(frame["score"].tolist() == [2, 7, 10])
fn missing(df: any) -> any: df["missing"]
let failed_lookup = try { frame[missing]; false } except builtins.KeyError { true }
assert(failed_lookup)

# Mutable metadata often lives inside an exact Python dictionary or list.
frame.attrs["unit"] = "cm"
assert(frame.attrs["unit"] == "cm")
let optimizer = torch.optim.SGD([weights], lr: 0.5)
let groups = optimizer.param_groups
optimizer.param_groups[0]["lr"] = 0.25
optimizer.param_groups[0]["lr"] *= 0.5
assert(optimizer.param_groups[0]["lr"] == 0.125)
assert(groups[0]["lr"] == 0.5)
optimizer.step()
assert(weights.tolist() == [1.5, 2.25])

# LambdaLR persists the callable's Python attributes and expects a fresh
# schedule to supply the function when restoring the state.
fn decay(epoch: int) -> float: 1.0 / (1.0 + epoch)
let scheduler = torch.optim.lr_scheduler.LambdaLR(optimizer, lr_lambda: decay)
let rule = python.keep(decay)
rule.version = 7
optimizer.zero_grad()
optimizer.step()
scheduler.step()
assert(scheduler.get_last_lr() == [0.0625])
let buffer = io.BytesIO()
torch.save(scheduler.state_dict(), buffer)
buffer.seek(0)
fn resumed(epoch: int) -> float: decay(epoch)
let resume = torch.optim.lr_scheduler.LambdaLR(optimizer, lr_lambda: resumed)
resume.load_state_dict(torch.load(buffer, weights_only: true))
assert(python.keep(resumed).version == 7)
assert(resume.get_last_lr() == [0.0625])

fn amplify(layer: any, args: any, result: any) -> any: result * 2
fn forward(operation: any, /, *args: any, **options: any) -> any {
    operation(...args, ...:options)
}
let call = python.keep(forward)
let layer = nn.Identity()
let hook = layer.register_forward_hook(amplify)
let data = torch.tensor([3.0, 4.0], requires_grad: true)
let loss = call(layer, input: data).sum()
loss.backward()
assert(data.grad.tolist() == [2.0, 2.0])
let copied = copy.deepcopy(layer)
hook.remove()
assert(call(layer, data).tolist() == [3.0, 4.0])
assert(call(copied, data).tolist() == [6.0, 8.0])

fn stamp(layer: any, state: any, prefix: str, metadata: any) {
    state[prefix + "revision"] = torch.tensor(7)
}
let registration = layer.register_state_dict_post_hook(stamp)
assert(layer.state_dict()["revision"].item() == 7)
registration.remove()
assert("revision" not in layer.state_dict())

assert(torch.is_grad_enabled())
with contextlib.suppress(builtins.ValueError) {
    with torch.no_grad() {
        assert(!torch.is_grad_enabled())
        assert(!(data * 2).requires_grad)
        builtins.int("not an int")
    }
}
assert(torch.is_grad_enabled())

let failed = false
let restored = false
try {
    with torch.no_grad() { data.reshape(3) }
} except builtins.RuntimeError as error {
    failed = python.isinstance(error, builtins.RuntimeError)
} finally {
    restored = torch.is_grad_enabled()
}
assert(failed)
assert(restored)
let singular = try {
    np.linalg.inv(np.zeros((2, 2)))
    false
} except np.linalg.LinAlgError { true }
assert(singular)
"#;
    let program = u_syntax::parse("scientific.u", source).unwrap();
    let mut interpreter = Interpreter::default();
    interpreter.set_foreign_module_loader(u_python::import_configured);
    interpreter.set_exception_handler(u_python::PythonExceptions);
    interpreter.run(&program, "scientific.u", source).unwrap();
}
