//! Exercise iterator consumers against real standard-library host values.
use u_runtime::Interpreter;

#[test]
fn foreign_streams_keep_their_cursor_and_reflected_arithmetic() {
    let source = r#"
use builtins
use itertools
use fractions.Fraction
let stream = builtins.iter([false, true, false])
assert(any_of(stream))
assert(collect(stream) == [false])
assert(!all_of(itertools.repeat(Fraction(0), 3)))
let parts = [Fraction(1, 2), Fraction(1, 3)]
assert(sum(parts) == Fraction(5, 6))
assert(sum(parts, start: Fraction(1, 6)) == 1)
assert(min(builtins.iter([9, 3, 5])) == 3)
assert(max(itertools.islice(itertools.count(10), 3)) == 12)
assert(collect(itertools.starmap(sum, [([1, 2],), ([3, 4],)])) == [3, 7])
"#;
    let program = u_syntax::parse("consumers.u", source).unwrap();
    u_python::configure(None, None).unwrap();
    let mut vm = Interpreter::default();
    vm.set_foreign_module_loader(u_python::import_configured);
    vm.run(&program, "consumers.u", source)
        .unwrap_or_else(|error| panic!("{error:?}"));
}
