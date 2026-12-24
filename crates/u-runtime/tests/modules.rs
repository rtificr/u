use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};
use u_runtime::{
    Interpreter, Value,
    module::{Module, ModuleCache},
};

#[test]
fn exports_are_live_binding_aliases() {
    let mut module = Module::default();
    module.set_export("count", Value::Int(0));
    let imported = module.get_export("count").unwrap();
    module.set_export("count", Value::Int(1));
    assert_eq!(imported.borrow().to_string(), "1");
}

#[test]
fn module_cache_executes_a_path_once() {
    let mut cache = ModuleCache::default();
    let first = cache.get_or_insert_with("state", || {
        let mut module = Module::default();
        module.set_export("count", Value::Int(0));
        module
    });
    let second = cache.get_or_insert_with("state", || panic!("must be cached"));
    assert!(std::rc::Rc::ptr_eq(&first, &second));
}

#[test]
fn filesystem_imports_are_public_live_aliases_and_support_use_trees() {
    let root = std::env::temp_dir().join(format!(
        "ulang-modules-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(root.join("game")).unwrap();
    fs::write(
        root.join("state.u"),
        "pub let count = 0\npub fn tick() -> () { count++ }\n",
    )
    .unwrap();
    fs::write(root.join("game.u"), "pub mod physics\n").unwrap();
    fs::write(root.join("game/physics.u"), "pub let value = 7\n").unwrap();
    let main = root.join("main.u");
    let source = "use state.{count, tick}\nuse state\nuse game\ntick()\nstate.count = 5\ncount + game.physics.value";
    fs::write(&main, source).unwrap();
    let program = u_syntax::parse(main.display().to_string(), source).unwrap();
    let result = Interpreter::default()
        .run(&program, main.display().to_string(), source)
        .unwrap();
    assert_eq!(result.to_string(), "12");
    fs::remove_dir_all(root).unwrap();
}
