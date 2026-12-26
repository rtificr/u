//! One operator implementation for expression evaluation, bytecode, update
//! expressions, primitive method calls and collection membership.
mod sequences;

use super::*;
use BinaryOp::*;
use std::cmp::Ordering;

fn operation(op: BinaryOp) -> (&'static str, &'static str) {
    match op {
        Add => ("Add", "add"),
        Sub => ("Sub", "sub"),
        Mul => ("Mul", "mul"),
        Div => ("Div", "div"),
        FloorDiv => ("FloorDiv", "floorDiv"),
        BitAnd => ("BitAnd", "bitAnd"),
        BitOr => ("BitOr", "bitOr"),
        BitXor => ("BitXor", "bitXor"),
        Shl => ("Shl", "shl"),
        Shr => ("Shr", "shr"),
        Rem => ("Rem", "rem"),
        Pow => ("Pow", "pow"),
        MatMul => ("MatMul", "matMul"),
        Eq | Ne => ("Eq", "eq"),
        Lt => ("Ord", "lt"),
        Le => ("Ord", "le"),
        Gt => ("Ord", "gt"),
        Ge => ("Ord", "ge"),
        And => ("And", "and"),
        Or => ("Or", "or"),
    }
}

/// By-value subset of the runtime representation used by numeric bytecode.
/// Keep operator behavior here so the VM and tree walker use the very same
/// overflow, division, exponentiation and mixed-comparison implementations.
#[derive(Clone, Copy, Default)]
pub(super) enum Scalar {
    Int(i64),
    Float(f64),
    Bool(bool),
    #[default]
    Unit,
}

impl Scalar {
    #[inline]
    pub(super) fn from_value(value: &Value) -> Option<Self> {
        Some(match *value {
            Value::Int(n) => Self::Int(n),
            Value::Float(n) => Self::Float(n),
            Value::Bool(b) => Self::Bool(b),
            Value::Unit => Self::Unit,
            _ => return None,
        })
    }

    /// Shared by normal evaluation and by straight-line register programs.
    /// Scalar operators are linked to immutable core declarations.
    #[inline]
    pub(super) fn unary(self, op: UnaryOp) -> Result<Self, String> {
        use std::sync::OnceLock;
        type Link = OnceLock<Result<(), String>>;
        static INVERT: Link = Link::new();
        static NEG_INT: Link = Link::new();
        static NEG_FLOAT: Link = Link::new();
        static NOT: Link = Link::new();
        let (interface, method) = unary_link(op).ok_or("expected unary value operation")?;
        let (link, primitive, result) = match (self, op) {
            (Self::Int(i), UnaryOp::Invert) => (&INVERT, "int", Some(Self::Int(!i))),
            (Self::Int(i), UnaryOp::Neg) => (&NEG_INT, "int", i.checked_neg().map(Self::Int)),
            (Self::Float(f), UnaryOp::Neg) => (&NEG_FLOAT, "float", Some(Self::Float(-f))),
            (Self::Bool(b), UnaryOp::Not) => (&NOT, "bool", Some(Self::Bool(!b))),
            _ => {
                return Err(format!(
                    "{} does not implement {interface}",
                    self.value().kind()
                ));
            }
        };
        link.get_or_init(|| contract::operator(primitive, interface, method))
            .clone()?;
        result.ok_or_else(|| "integer overflow".to_owned())
    }

    #[inline]
    pub(super) fn value(self) -> Value {
        match self {
            Self::Int(v) => Value::Int(v),
            Self::Float(v) => Value::Float(v),
            Self::Bool(v) => Value::Bool(v),
            Self::Unit => Value::Unit,
        }
    }
}

/// Core operator declarations are immutable for the lifetime of the process.
/// Resolve their contracts once per instruction, before entering a hot loop.
#[derive(Clone, Copy)]
pub(super) struct ScalarOp {
    pub op: BinaryOp,
    int: bool,
    float: bool,
    boolean: bool,
}

impl ScalarOp {
    #[inline]
    pub(super) fn new(op: BinaryOp) -> Self {
        // Primitive contracts come exclusively from the immutable bundled
        // core. Resolve each used operator once, including for tree walking.
        // New operators beyond the current last variant still resolve normally.
        use std::sync::OnceLock;
        const COUNT: usize = BinaryOp::Or as usize + 1;
        static CACHE: [OnceLock<ScalarOp>; COUNT] = [const { OnceLock::new() }; COUNT];
        match CACHE.get(op as usize) {
            // Keep a statically known opcode visible to the optimizer
            // while sharing the expensive contract lookup. Reductions
            // use a fixed Add and need no per-item operator dispatch.
            Some(slot) => Self {
                op,
                ..*slot.get_or_init(|| Self::resolve(op))
            },
            None => Self::resolve(op),
        }
    }

    fn resolve(op: BinaryOp) -> Self {
        let (interface, method) = operation(op);
        let linked = |primitive| contract::operator(primitive, interface, method).is_ok();
        Self {
            op,
            int: linked("int"),
            float: linked("float"),
            boolean: linked("bool"),
        }
    }

    /// Monomorphic arithmetic stores retain the exact type that passed
    /// the declaration's contract. Return false before mutating on a miss.
    #[inline(always)]
    pub(super) fn update(self, lhs: Scalar, rhs: Scalar, dest: &mut Scalar) -> bool {
        match (lhs, rhs, dest) {
            (Scalar::Int(a), Scalar::Int(b), Scalar::Int(out)) if self.int => {
                let Ok(v) = checked_integer(a, self.op, b) else {
                    return false;
                };
                *out = v;
            }
            (Scalar::Float(a), Scalar::Float(b), Scalar::Float(out)) if self.float => {
                let Ok(v) = floating_point(a, self.op, b) else {
                    return false;
                };
                *out = v;
            }
            _ => return false,
        }
        true
    }

    /// No coercion or side effect occurs here. Uncommon type combinations
    /// and checked failures go through the usual diagnostic-producing path.
    #[inline(always)]
    pub(super) fn apply(self, a: Scalar, b: Scalar) -> Option<Scalar> {
        use Scalar::*;
        match (a, b) {
            (Int(x), Int(y)) if self.int => integer(x, self.op, y).ok(),
            (Float(x), Float(y)) if self.float => float(x, self.op, y).ok(),
            (Int(x), Float(y)) if self.float => mixed(x, self.op, y, false).ok(),
            (Float(x), Int(y)) if self.float => mixed(y, self.op, x, true).ok(),
            (Bool(x), Bool(y)) if self.boolean => boolean(x, self.op, y).ok(),
            _ => None,
        }
    }
}

#[inline]
fn compare(op: BinaryOp, order: Option<Ordering>) -> Scalar {
    use Ordering::*;
    Scalar::Bool(match op {
        Eq => order == Some(Equal),
        Ne => order != Some(Equal),
        Lt => order == Some(Less),
        Le => matches!(order, Some(Less | Equal)),
        Gt => order == Some(Greater),
        Ge => matches!(order, Some(Greater | Equal)),
        _ => unreachable!("comparison"),
    })
}

// Avoid rounding an integer to the same f64 as a neighboring integer above
// 2^53. The positive i64 limit is exclusive and itself exactly representable.
pub(super) fn mixed_order(integer: i64, float: f64) -> Option<Ordering> {
    if float.is_nan() {
        return None;
    }
    if float >= -(i64::MIN as f64) {
        return Some(Ordering::Less);
    }
    if float < i64::MIN as f64 {
        return Some(Ordering::Greater);
    }
    Some(integer.cmp(&(float as i64)).then_with(|| {
        (integer as f64)
            .partial_cmp(&float)
            .unwrap_or(Ordering::Equal)
    }))
}

fn checked_power(mut base: i64, mut exponent: i64) -> Result<Option<i64>, &'static str> {
    if exponent < 0 {
        return Err("integer exponent must be non-negative");
    }
    let mut result = 1i64;
    while exponent > 0 {
        if exponent & 1 != 0 {
            let Some(product) = result.checked_mul(base) else {
                return Ok(None);
            };
            result = product;
        }
        exponent >>= 1;
        if exponent > 0 {
            let Some(square) = base.checked_mul(base) else {
                return Ok(None);
            };
            base = square;
        }
    }
    Ok(Some(result))
}

#[inline(always)]
fn integer(a: i64, op: BinaryOp, b: i64) -> Result<Scalar, &'static str> {
    if matches!(op, Eq | Ne | Lt | Le | Gt | Ge) {
        return Ok(compare(op, Some(a.cmp(&b))));
    }
    checked_integer(a, op, b).map(Scalar::Int)
}

#[inline(always)]
fn checked_integer(a: i64, op: BinaryOp, b: i64) -> Result<i64, &'static str> {
    let result = match op {
        Add => a.checked_add(b),
        Sub => a.checked_sub(b),
        Mul => a.checked_mul(b),
        Div | FloorDiv if b == 0 => return Err("integer division by zero"),
        Rem if b == 0 => return Err("integer remainder by zero"),
        Div => a.checked_div(b),
        FloorDiv => a.checked_div(b).map(|q| {
            // Correct truncation only for negative, nonintegral quotients.
            // A quotient of MIN is exact, so the adjustment cannot underflow.
            if (a < 0) != (b < 0) && a % b != 0 {
                q - 1
            } else {
                q
            }
        }),
        BitAnd => Some(a & b),
        BitOr => Some(a | b),
        BitXor => Some(a ^ b),
        Shl | Shr if !(0..64).contains(&b) => return Err("shift count must be between 0 and 63"),
        Shl => i64::try_from(i128::from(a) << b).ok(),
        Shr => Some(a >> b),
        Rem => a.checked_rem(b),
        Pow => checked_power(a, b)?,
        _ => return Err("invalid integer operator"),
    };
    result.ok_or("integer overflow")
}

#[inline(always)]
fn float(a: f64, op: BinaryOp, b: f64) -> Result<Scalar, &'static str> {
    if matches!(op, Eq | Ne | Lt | Le | Gt | Ge) {
        return Ok(compare(op, a.partial_cmp(&b)));
    }
    floating_point(a, op, b).map(Scalar::Float)
}

#[inline(always)]
fn floating_point(a: f64, op: BinaryOp, b: f64) -> Result<f64, &'static str> {
    Ok(match op {
        Add => a + b,
        Sub => a - b,
        Mul => a * b,
        Div => a / b,
        FloorDiv if b == 0.0 => return Err("floating-point floor division by zero"),
        FloorDiv => floor_quotient(a, b),
        Rem => a % b,
        Pow => a.powf(b),
        _ => return Err("invalid floating-point operator"),
    })
}

/// Derive the quotient from the remainder so values just below a multiple
/// (for example 1.0 // 0.1) stay on the correct side of the boundary.
/// Round away the tiny error introduced by subtraction and division.
fn floor_quotient(a: f64, b: f64) -> f64 {
    let rem = a % b;
    let mut quotient = (a - rem) / b;
    if rem != 0.0 && rem.is_sign_negative() != b.is_sign_negative() {
        quotient -= 1.0;
    }
    if quotient == 0.0 {
        0.0_f64.copysign(a / b)
    } else {
        let lower = quotient.floor();
        if quotient - lower > 0.5 {
            lower + 1.0
        } else {
            lower
        }
    }
}

#[inline]
fn mixed(i: i64, op: BinaryOp, f: f64, reversed: bool) -> Result<Scalar, &'static str> {
    if matches!(op, Eq | Ne | Lt | Le | Gt | Ge) {
        let order = mixed_order(i, f);
        Ok(compare(
            op,
            if reversed {
                order.map(Ordering::reverse)
            } else {
                order
            },
        ))
    } else if reversed {
        float(f, op, i as f64)
    } else {
        float(i as f64, op, f)
    }
}

#[inline]
fn boolean(x: bool, op: BinaryOp, y: bool) -> Result<Scalar, &'static str> {
    Ok(Scalar::Bool(match op {
        Eq => x == y,
        Ne => x != y,
        And => x && y,
        Or => x || y,
        BitAnd => x & y,
        BitOr => x | y,
        BitXor => x ^ y,
        _ => return Err("invalid boolean operator"),
    }))
}

pub(super) fn short_circuit(a: &Value, op: BinaryOp) -> bool {
    matches!((a, op), (Value::Bool(false), And) | (Value::Bool(true), Or))
}

fn unary_link(op: UnaryOp) -> Option<(&'static str, &'static str)> {
    match op {
        UnaryOp::Neg => Some(("Neg", "neg")),
        UnaryOp::Not => Some(("Not", "not")),
        UnaryOp::Invert => Some(("Invert", "invert")),
        _ => None,
    }
}

impl Session {
    pub(super) fn unary(
        &self,
        op: UnaryOp,
        value: Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        if let Some(scalar) = Scalar::from_value(&value) {
            return s.at(span, scalar.unary(op).map(Scalar::value));
        }
        let (interface, method) =
            unary_link(op).ok_or_else(|| s.error(span, "expected unary value operation"))?;
        match value {
            Value::Foreign(v) => s.at(span, v.unary(op)),
            Value::Instance(instance) if instance.borrow().class.implements(interface) => {
                let callable = self.bound(instance, method, s, span)?;
                self.call(callable, CallArgs::default(), s, span, None)
            }
            other => Err(s.error(
                span,
                format!("{} does not implement {interface}", other.kind()),
            )),
        }
    }

    pub(super) fn binary(
        &self,
        a: Value,
        op: BinaryOp,
        b: Value,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        let (interface, method) = operation(op);
        // Operators consume current values. A projection returned directly
        // from a call has not passed through a binding read yet.
        let a = if let Value::View(view) = a {
            s.at(span, view.materialize())?
        } else {
            a
        };
        let b = if let Value::View(view) = b {
            s.at(span, view.materialize())?
        } else {
            b
        };
        // Delegate rich comparisons too. In a vectorized backend their
        // result can itself be a backend value, such as a boolean array.
        if let Value::Foreign(object) = &a {
            return s.at(
                span,
                object.binary_with_context(op, b, false, &self.context),
            );
        }
        if let Value::Foreign(object) = &b {
            return s.at(span, object.binary_with_context(op, a, true, &self.context));
        }
        if let Value::Instance(instance) = &a
            && instance.borrow().class.implements(interface)
        {
            let callable = self.bound(instance.clone(), method, s, span)?;
            let result = self.call(callable, CallArgs::positional([b]), s, span, None)?;
            if matches!(op, Eq | Ne | Lt | Le | Gt | Ge) {
                let Value::Bool(value) = result else {
                    return Err(s.error(span, format!("{interface}.{method} must return bool")));
                };
                return Ok(Value::Bool(if op == Ne { !value } else { value }));
            }
            return Ok(result);
        }
        let require = |name| {
            let linked = match name {
                "int" => ScalarOp::new(op).int,
                "float" => ScalarOp::new(op).float,
                "bool" => ScalarOp::new(op).boolean,
                _ => false,
            };
            if linked {
                Ok(())
            } else {
                // Use the original lookup for other types and its precise
                // diagnostic for an absent primitive implementation.
                s.at(span, contract::operator(name, interface, method))
            }
        };
        match (&a, &b) {
            (Value::Int(x), Value::Int(y)) => {
                require("int")?;
                s.at(span, integer(*x, op, *y).map_err(String::from))
                    .map(Scalar::value)
            }
            (Value::Float(x), Value::Float(y)) => {
                require("float")?;
                s.at(span, float(*x, op, *y).map_err(String::from))
                    .map(Scalar::value)
            }
            (Value::Int(x), Value::Float(y)) => {
                require("float")?;
                s.at(span, mixed(*x, op, *y, false).map_err(String::from))
                    .map(Scalar::value)
            }
            (Value::Float(x), Value::Int(y)) => {
                require("float")?;
                s.at(span, mixed(*y, op, *x, true).map_err(String::from))
                    .map(Scalar::value)
            }
            (Value::Bool(x), Value::Bool(y)) => {
                require("bool")?;
                s.at(span, boolean(*x, op, *y).map_err(String::from))
                    .map(Scalar::value)
            }
            (Value::Str(x), Value::Str(y)) => {
                require("str")?;
                match op {
                    Eq => Ok(Value::Bool(x == y)),
                    Ne => Ok(Value::Bool(x != y)),
                    Lt | Le | Gt | Ge => Ok(compare(op, Some(x.cmp(y))).value()),
                    Add => Ok(Value::Str(format!("{x}{y}"))),
                    _ => Err(s.error(span, "invalid string operator")),
                }
            }
            (Value::Array(x), Value::Array(y)) if op == Add => {
                let values = x
                    .borrow()
                    .iter()
                    .chain(y.borrow().iter())
                    .map(copy)
                    .collect();
                Ok(Value::Array(Rc::new(RefCell::new(values))))
            }
            (Value::Tuple(x), Value::Tuple(y)) if op == Add => {
                s.at(span, sequences::items(x, y, 1)).map(Value::Tuple)
            }
            (Value::Str(text), Value::Int(n)) | (Value::Int(n), Value::Str(text)) if op == Mul => {
                s.at(span, sequences::text(text, *n)).map(Value::Str)
            }
            (Value::Array(xs), Value::Int(n)) | (Value::Int(n), Value::Array(xs)) if op == Mul => {
                let values = s.at(span, sequences::items(&xs.borrow(), &[], *n))?;
                Ok(Value::Array(Rc::new(RefCell::new(values))))
            }
            (Value::Tuple(xs), Value::Int(n)) | (Value::Int(n), Value::Tuple(xs)) if op == Mul => {
                s.at(span, sequences::items(xs, &[], *n)).map(Value::Tuple)
            }
            _ if matches!(op, Eq | Ne) => {
                require("any")?;
                let same = self.structural(&a, &b, s, span)?;
                Ok(Value::Bool(if op == Ne { !same } else { same }))
            }
            _ => Err(s.error(
                span,
                format!(
                    "invalid operands for {interface}: {} and {}",
                    a.kind(),
                    b.kind()
                ),
            )),
        }
    }

    pub(super) fn equal(&self, a: &Value, b: &Value, s: &Source, span: &Span) -> Outcome<bool> {
        let _depth = s.at(span, self.reserve_depth(2))?;
        let result = self.binary(copy(a), Eq, copy(b), s, span)?;
        // Rich comparison may return a host container which the bridge
        // unboxed. Preserve its explicit boolean meaning for membership,
        // structural equality and sentinel iteration.
        s.at(span, convert::boolean(&result))
    }
    fn sequence_equal(&self, a: &[Value], b: &[Value], s: &Source, span: &Span) -> Outcome<bool> {
        if a.len() != b.len() {
            return Ok(false);
        }
        for (x, y) in a.iter().zip(b) {
            if !self.equal(x, y, s, span)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn structural(&self, a: &Value, b: &Value, s: &Source, span: &Span) -> Outcome<bool> {
        Ok(match (a, b) {
            (Value::Unit, Value::Unit) => true,
            (Value::Array(x), Value::Array(y)) => {
                let x = x.borrow().clone();
                let y = y.borrow().clone();
                self.sequence_equal(&x, &y, s, span)?
            }
            (Value::Tuple(x), Value::Tuple(y)) => self.sequence_equal(x, y, s, span)?,
            (Value::Dict(x), Value::Dict(y)) => {
                let x = x.borrow().clone();
                let y = y.borrow().clone();
                if x.len() != y.len() {
                    return Ok(false);
                }
                for (key, value) in &x {
                    let Some(other) = y.get(key) else {
                        return Ok(false);
                    };
                    if !self.equal(value, other, s, span)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Value::Tag(x, fields, _, Some(owner)), Value::Tag(y, other, _, Some(other_owner))) => {
                Rc::ptr_eq(owner, other_owner)
                    && x == y
                    && self.sequence_equal(fields, other, s, span)?
            }
            (Value::Ref(a), Value::Ref(b)) => a.same_storage(b),
            (Value::Instance(x), Value::Instance(y)) => Rc::ptr_eq(x, y),
            (Value::Function(x), Value::Function(y)) => Rc::ptr_eq(x, y),
            (Value::CheckedFunction(x), Value::CheckedFunction(y)) => Rc::ptr_eq(x, y),
            (Value::Builtin(x), Value::Builtin(y)) => x == y,
            (Value::Native(x), Value::Native(y)) => std::ptr::fn_addr_eq(*x, *y),
            (Value::Class(x), Value::Class(y)) => Rc::ptr_eq(x, y),
            (Value::Enum(x), Value::Enum(y)) => Rc::ptr_eq(x, y),
            (Value::Interface(x), Value::Interface(y)) => Rc::ptr_eq(x, y),
            (Value::Module(x), Value::Module(y)) => Rc::ptr_eq(x, y),
            (Value::Iterator(x), Value::Iterator(y))
            | (Value::IteratorNext(x), Value::IteratorNext(y)) => Rc::ptr_eq(x, y),
            (Value::BoundMethod(x, f, _), Value::BoundMethod(y, g, _)) => {
                Rc::ptr_eq(x, y) && Rc::ptr_eq(f, g)
            }
            (Value::TagConstructor(x, _, _, owner), Value::TagConstructor(y, _, _, other)) => {
                x == y && Rc::ptr_eq(owner, other)
            }
            _ => false,
        })
    }
    pub(super) fn primitive_method(
        &self,
        target: Value,
        name: &str,
        args: Vec<Value>,
        s: &Source,
        span: &Span,
    ) -> Outcome<Value> {
        let unary = match name {
            "neg" => Some(UnaryOp::Neg),
            "not" => Some(UnaryOp::Not),
            "invert" => Some(UnaryOp::Invert),
            _ => None,
        };
        if let Some(op) = unary {
            return self.unary(op, target, s, span);
        }
        let op = [
            Add, Sub, Mul, Div, FloorDiv, BitAnd, BitOr, BitXor, Shl, Shr, Rem, Pow, Eq, Lt, Le,
            Gt, Ge, And, Or,
        ]
        .into_iter()
        .find(|op| operation(*op).1 == name)
        .ok_or_else(|| s.error(span, "unknown primitive operation"))?;
        let other = args
            .into_iter()
            .next()
            .ok_or_else(|| s.error(span, "missing operand"))?;
        let ty = u_types::parse_type(&target.kind());
        let other = s.at(span, self.coerce(&ty, other))?;
        self.binary(target, op, other, s, span)
    }
}
