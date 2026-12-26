//! Length reads, guarded writes and the contract on their common storage.
use super::{Interpreter, Value, execute};
use std::{any::Any, cell::Cell, collections::HashMap, rc::Rc};
use u_runtime::{
    CallbackContext, Engine,
    foreign::{CallArgs, ForeignValue},
};

const ENGINES: [Engine; 2] = [Engine::Auto, Engine::Interpreter];

pub(super) fn checked(text: &str) {
    let file = "length.u";
    let program = u_syntax::parse(file, text).unwrap();
    let analysis = u_types::analyze(&program, file, text, &[], &HashMap::new());
    assert!(analysis.errors.is_empty(), "{:?}", analysis.errors);
    for engine in ENGINES {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.set_expression_types(HashMap::from([(file.into(), analysis.expr_types.clone())]));
        vm.set_argument_types(HashMap::from([(
            file.into(),
            analysis.argument_types.clone(),
        )]));
        vm.set_call_contracts(HashMap::from([(
            file.into(),
            analysis.call_contracts.clone(),
        )]));
        vm.run(&program, file, text)
            .unwrap_or_else(|err| panic!("{engine:?}: {err:?}"));
    }
}

#[test]
fn length_observes_current_storage_through_aliases_without_changing_call_semantics() {
    checked(
        r#"
let query = len
let xs = [1, 2]
let map: dict<str, int> = {}
let rows = [[1, 2], [3]]
let pos = 0
assert(query(rows[pos++]) == 2 && pos == 1)
assert(len(rows[pos++]) == 1 && pos == 2)
let size = &xs
size.push(3)
assert(len(*size) == 3)
assert(query(...(xs,)) == 3)
for label in ["red", "green", "red", "blue"] {
    map.setdefault(label, len(map))
}
assert(query(map) == 3 && map["blue"] == 2)
assert(len("É🍏") == 2 && query((1, 2, 3)) == 3)
fn local() -> int {
    fn len(items: [int]) -> int {
        items.append(99)
        items.len()
    }
    len(xs)
}
assert(local() == 4)
assert(query(xs) == 3 && xs == [1, 2, 3])
let dynamic: any = len
assert(try { dynamic(value: xs); false } except as e { e.contains("named arguments") })
assert(try { dynamic(...(xs, xs)); false } except as e { e.contains("1 argument") })
let cursor = range(3)
assert(try { dynamic(cursor); false } except as e { e.contains("length") })
assert(cursor.next() == Some(0))
"#,
    );
}

#[test]
fn excessive_nesting_still_points_at_the_length_operand() {
    for engine in ENGINES {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        execute(&mut vm,
            "let deep:any=0; for i in range(96) { deep=[deep] }; let measure=len; assert(measure(deep)==1)",
        ).unwrap();
        for operand in ["[deep]", "{1:deep}", "(deep,)", "Some(deep)"] {
            let program = format!("measure({operand})");
            let err = execute(&mut vm, &program).unwrap_err();
            assert!(err.message.contains("nesting limit"), "{err}");
            assert_eq!(&program[err.span.offset()..][..err.span.len()], operand);
        }
    }
}

#[test]
fn writes_count_the_destination_before_replacing_or_shifting_slots() {
    checked(
        r#"
let item: any = 0
for i in range(95) { item = [item] }
let deep: any = [item]
let xs: [any] = [7]
let table: dict<int, any> = {0: 8}
let x = &xs[0]
let y = &table[0]
assert(try { xs.push(deep); false } except as e { e.contains("nesting limit") })
assert(try { xs.append(deep); false } except as e { e.contains("nesting limit") })
assert(try { xs.insert(0, deep); false } except as e { e.contains("nesting limit") })
assert(try { xs[0] = deep; false } except as e { e.contains("nesting limit") })
assert(try { *x = deep; false } except as e { e.contains("nesting limit") })
assert(try { table[0] = deep; false } except as e { e.contains("nesting limit") })
assert(try { table[1] = deep; false } except as e { e.contains("nesting limit") })
assert(try { table.insert(0, deep); false } except as e { e.contains("nesting limit") })
assert(try { *y = deep; false } except as e { e.contains("nesting limit") })
assert(*x == 7 && *y == 8 && len(xs) == 1 && len(table) == 1)
xs.append(item)
xs.insert(1, item)
xs[0] = item
table.insert(1, item)
table[0] = item
assert(len(xs) == 3 && len(table) == 2)
assert(len(*x) == 1 && len(*y) == 1)
"#,
    );
}

struct Count {
    calls: Cell<usize>,
    context: CallbackContext,
    update: Value,
}

impl ForeignValue for Count {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn display(&self) -> String {
        unreachable!()
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        unreachable!()
    }
    fn get_member(&self, _: &str) -> Result<Value, String> {
        unreachable!()
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        unreachable!()
    }

    fn length(&self) -> Result<usize, String> {
        self.calls.set(self.calls.get() + 1);
        if self.calls.get() == 3 {
            return Err("sample unavailable".into());
        }
        let count = self
            .context
            .call_value(self.update.clone(), CallArgs::default())?;
        let Value::Int(n) = count else {
            panic!("expected an integer count")
        };
        Ok(n as usize)
    }
}

#[test]
fn a_foreign_length_can_reenter_and_fail_once_at_the_call_site() {
    for engine in ENGINES {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        let update = execute(
            &mut vm,
            "let xs:[int]=[]; fn update()->int { xs.push(1); len(xs) }; update",
        )
        .unwrap();
        let count = Rc::new(Count {
            calls: Cell::new(0),
            context: vm.callback_context(),
            update,
        });
        let host = count.clone();
        vm.set_foreign_module_loader(move |_| Ok(Value::Foreign(host.clone())));
        execute(
            &mut vm,
            "use sample; let saved=len; assert(len(sample)==1 && saved(sample)==2)",
        )
        .unwrap();
        let source = "1 + saved(sample)";
        let err = execute(&mut vm, source).unwrap_err();
        assert!(err.message.contains("sample unavailable"), "{err}");
        assert_eq!(
            &source[err.span.offset()..][..err.span.len()],
            "saved(sample)"
        );
        execute(&mut vm, "assert(len(sample)==3)").unwrap();
        assert_eq!(count.calls.get(), 4);
    }
}

struct DeepRow;

impl ForeignValue for DeepRow {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn display(&self) -> String {
        unreachable!()
    }
    fn call(&self, _: CallArgs) -> Result<Value, String> {
        unreachable!()
    }
    fn get_member(&self, _: &str) -> Result<Value, String> {
        unreachable!()
    }
    fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
        unreachable!()
    }
    fn container_snapshot(
        &self,
        kind: u_runtime::foreign::ContainerKind,
        _: &CallbackContext,
    ) -> Result<Value, u_runtime::foreign::SnapshotError> {
        assert_eq!(kind, u_runtime::foreign::ContainerKind::Array);
        let mut value = Value::Int(0);
        for _ in 0..96 {
            value = Value::Array(Rc::new(std::cell::RefCell::new(vec![value])));
        }
        Ok(value)
    }
}

#[test]
fn narrowing_a_host_handle_cannot_add_an_overdeep_row() {
    for engine in ENGINES {
        let mut vm = Interpreter::default();
        vm.set_engine(engine);
        vm.set_foreign_module_loader(|_| Ok(Value::Foreign(Rc::new(DeepRow))));
        execute(
            &mut vm,
            "use deep; let rows: [[any]] = [[1]]; let table: dict<int,[any]> = {0:[2]}",
        )
        .unwrap();
        for operation in [
            "rows.push(deep)",
            "rows.insert(0,deep)",
            "rows[0]=deep",
            "rows.extend([deep])",
            "rows.extend(deep for i in range(2))",
            "table.insert(0,deep)",
            "table[1]=deep",
            "table.setdefault(1,deep)",
        ] {
            let err = execute(&mut vm, operation).expect_err(operation);
            assert!(
                err.message.contains("nesting limit"),
                "{operation}: {err:?}"
            );
            execute(&mut vm, "assert(rows==[[1]] && table=={0:[2]})").unwrap();
        }
    }
}
