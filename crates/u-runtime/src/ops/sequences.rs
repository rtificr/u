//! Preflight the complete by-value result before allocating. Repeating a
//! single row can duplicate a large tree of values or strings.
use super::{Key, NESTING_LIMIT, Place, Type, Value, VariantConstructor, copy};

const MAX_VALUES: usize = 1_000_000;
const MAX_BYTES: usize = 64 * 1024 * 1024;

fn values_limit() -> String {
    format!("sequence result exceeds the limit of {MAX_VALUES} values")
}

fn bytes_limit() -> String {
    format!("sequence result exceeds the limit of {MAX_BYTES} string bytes")
}

pub(super) fn text(source: &str, count: i64) -> Result<String, String> {
    if source.is_empty() || count <= 0 {
        return Ok(String::new());
    }
    let bytes = usize::try_from(count)
        .ok()
        .and_then(|n| source.len().checked_mul(n))
        .filter(|&n| n <= MAX_BYTES)
        .ok_or_else(bytes_limit)?;
    let mut out = String::new();
    out.try_reserve_exact(bytes)
        .map_err(|_| "cannot allocate repeated string")?;
    out.push_str(source);
    while out.len() < bytes {
        // Both lengths are multiples of the original UTF-8 byte count.
        out.extend_from_within(..out.len().min(bytes - out.len()));
    }
    Ok(out)
}

/// Concatenation uses both slices once. Repetition uses only the first slice.
/// Empty tuples here are real sequences, distinct from the unit literal.
pub(super) fn items(left: &[Value], right: &[Value], count: i64) -> Result<Vec<Value>, String> {
    if count <= 0 || (left.is_empty() && right.is_empty()) {
        return Ok(Vec::new());
    }
    let count = usize::try_from(count).map_err(|_| values_limit())?;
    let size = left
        .len()
        .checked_add(right.len())
        .and_then(|n| n.checked_mul(count))
        .filter(|&n| n <= MAX_VALUES)
        .ok_or_else(values_limit)?;
    // Divide first so we only walk one copy, even for hostile counts.
    let mut budget = Budget {
        values: MAX_VALUES / count,
        bytes: MAX_BYTES / count,
    };
    let source = left.iter().chain(right);
    for item in source.clone() {
        budget.value(item, true, 1)?;
    }
    let mut out = Vec::new();
    out.try_reserve_exact(size)
        .map_err(|_| "cannot allocate sequence result")?;
    if right.is_empty()
        && let [item] = left
        && let Some(scalar) = super::Scalar::from_value(item)
    {
        // A single repeated primitive needs no per-copy iterator or clone.
        // The full size and payload checks above still apply to every row.
        out.resize_with(size, || scalar.value());
    } else {
        for _ in 0..count {
            out.extend(source.clone().map(copy));
        }
    }
    Ok(out)
}

struct Budget {
    values: usize,
    bytes: usize,
}

impl Budget {
    fn slot(&mut self) -> Result<(), String> {
        self.values = self.values.checked_sub(1).ok_or_else(values_limit)?;
        Ok(())
    }

    fn string(&mut self, text: &str) -> Result<(), String> {
        self.bytes = self.bytes.checked_sub(text.len()).ok_or_else(bytes_limit)?;
        Ok(())
    }

    // Mirror value::copy. A bound receiver or reference is cloned rather
    // than read: charge its owned metadata, never follow shared storage.
    fn value(&mut self, value: &Value, deep: bool, depth: usize) -> Result<(), String> {
        if depth > NESTING_LIMIT {
            return Err("U value nesting limit exceeded".into());
        }
        self.slot()?;
        match value {
            Value::Str(text) => self.string(text)?,
            Value::Array(xs) if deep => {
                for item in xs.borrow().iter() {
                    self.value(item, true, depth + 1)?;
                }
            }
            Value::View(view) if deep => {
                for item in view.snapshot()? {
                    self.value(&item, true, depth + 1)?;
                }
            }
            Value::Dict(dict) if deep => {
                for (key, item) in dict.borrow().iter() {
                    if let Key::S(name) = key {
                        self.string(name)?;
                    }
                    self.value(item, true, depth + 1)?;
                }
            }
            Value::Tuple(xs) | Value::Tag(_, xs, ..) => {
                if let Value::Tag(name, _, disc, _) = value {
                    self.string(name)?;
                    if let Some(disc) = disc {
                        self.value(disc, false, depth + 1)?;
                    }
                }
                for item in xs {
                    self.value(item, deep, depth + 1)?;
                }
            }
            Value::TagConstructor(name, signature, disc, _) => {
                self.string(name)?;
                if let Some(disc) = disc {
                    self.value(disc, false, depth + 1)?;
                }
                match signature {
                    VariantConstructor::Unit => (),
                    VariantConstructor::Tuple(types) => self.types(types)?,
                    VariantConstructor::Fields(fields) => self.fields(fields)?,
                }
            }
            Value::Method(receiver, name) => {
                self.string(name)?;
                self.value(receiver, false, depth + 1)?;
            }
            Value::BoundEnumMethod(receiver, _) => self.value(receiver, false, depth + 1)?,
            Value::Slice { start, stop, step } => {
                for bound in [start, stop, step].into_iter().flatten() {
                    self.value(bound, false, depth + 1)?;
                }
            }
            Value::Ref(place) => {
                let mut target = place;
                while let Place::Checked(check) = target {
                    self.ty(&check.hint.ty)?;
                    target = &check.target;
                }
                match target {
                    Place::Dict(_, Key::S(key), _)
                    | Place::DictItem(_, Key::S(key), _)
                    | Place::Foreign(_, key) => self.string(key)?,
                    Place::ForeignItem(_, key) => self.value(key, false, depth + 1)?,
                    _ => (),
                }
            }
            _ => (),
        }
        Ok(())
    }

    // Constructor signatures and narrowed reference hints own their types.
    fn ty(&mut self, ty: &Type) -> Result<(), String> {
        self.slot()?;
        match ty {
            Type::Tuple(types) | Type::Union(types) => self.types(types),
            Type::Applied(name, types) => {
                self.string(name)?;
                self.types(types)
            }
            Type::Generic(name) | Type::Named(name) | Type::Object(name) | Type::Module(name) => {
                self.string(name)
            }
            Type::Ref(inner) | Type::Array(inner) | Type::Iterator(inner) => self.ty(inner),
            Type::Dict(key, value) => {
                self.ty(key)?;
                self.ty(value)
            }
            Type::Function { params, result } => {
                self.fields(params)?;
                self.ty(result)
            }
            _ => Ok(()),
        }
    }

    fn types(&mut self, types: &[Type]) -> Result<(), String> {
        types.iter().try_for_each(|ty| self.ty(ty))
    }

    fn fields(&mut self, fields: &[(String, Type)]) -> Result<(), String> {
        for (name, ty) in fields {
            self.string(name)?;
            self.ty(ty)?;
        }
        Ok(())
    }
}
