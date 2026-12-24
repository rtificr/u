//! Rich inferred call surfaces cross structural storage. Explicit fn
//! annotations still expose a single, fixed positional projection.
use std::collections::HashMap;
use u_syntax::ParameterKind;
use u_types::{Analysis, Type};

fn check(source: &str) -> Analysis {
    let ast = u_syntax::parse("stored.u", source)
        .unwrap_or_else(|e| panic!("{e} at {} in {source}", e.span.offset()));
    u_types::analyze(&ast, "stored.u", source, &[], &HashMap::new())
}

fn ok(source: &str) -> Analysis {
    let analysis = check(source);
    assert!(
        analysis.errors.is_empty(),
        "{:?}\n{source}",
        analysis.errors
    );
    analysis
}

fn result(source: &str) -> String {
    ok(source).expr_types.last().unwrap().1.to_string()
}

fn bad(source: &str, part: &str) {
    let analysis = check(source);
    assert!(
        analysis.errors.iter().any(|e| e.message.contains(part)),
        "expected {part:?}, got {:?}\n{source}",
        analysis.errors
    );
}

const SCALE: &str = "fn scale(x:int,factor:int=2)->int:x*factor;";
const CHOICES: &str = "
fn scale(x:int,factor:int=2)->int:x*factor
fn shift(x:int,*,factor:int=1)->int:x+factor
fn required(x:int,*,factor:int)->int:x+factor
fn other(x:int,factor:int=3)->int:x*factor
";

#[test]
fn defaults_reach_every_callable_read_in_nested_storage() {
    for expr in [
        "let ops=[scale]; ops[0](4)",
        "let ops=(scale,); let (f,)=ops; f(4)",
        "let ops=[scale]; let (f,)=ops; f(x:4)",
        "let record=(\"score\", scale); record[-1](4)",
        "let stages=[(\"a\",scale)]; let (_,f)=stages[0]; f(1)",
        "let t=(\"s\",scale,0); let a,...ops,b=t; ops[0](3)",
        "let ops={\"s\":scale}; ops[\"s\"](4)",
        "let ops={\"s\":scale}; ops.values()[0](4)",
        "let ops={\"s\":scale}; let (_,f)=next(iter(ops)); f(4)",
        "let ops={\"s\":scale}; ops.get(\"s\",scale)(4)",
        "let ops=[scale]; next(iter(ops))(4)",
        "let ops=[scale]; collect(ops.iter())[0](4)",
        "let ops=[scale]; ops.remove(0)(4)",
        "let ops=[scale]; next((f for f in ops))(4)",
        "let ops=[scale]; next(map(|f|f,ops))(4)",
        "let fs=[scale]*2; fs[-1](4)",
        "let fs=(scale,)*2; fs[-1](4)",
        "let fs=(scale,)+(scale,); let i=0; fs[i](4)",
        "let fs=[scale]; fs[:][0](4)",
        "let fs=[scale]; let ptr=&fs[0]; (*ptr)(4)",
        "let f=scale; let ptr=&f; (*ptr)(4)",
        "let v=Some(scale); match v {Some(f):f(4) None:0}",
        "let ops=[scale]; next(iter(ops),scale)(4)",
        "fn id<T>(x:T)->T:x; id(scale)(4)",
        "let make=|| scale; make()(4)",
        "let make=|| {return scale}; make()(4)",
    ] {
        let source = format!("{SCALE} {expr}");
        assert_eq!(result(&source), "int", "{source}");
    }
    ok(&format!(
        r#"{SCALE}
        let stages={{"train":scale}}
        for label, stage in stages {{ let n:int=stage(4) }}
        let trained:[int]=[f(4) for _,f in stages]
        let ops=[scale]
        let result:[int]=collect(map(|f|f(x:1),ops))
        let via:[int]=collect(map(ops[0],[1]))
        let args=(scale,[4])
        let scores:[int]=collect(map(...args))
        let batches=batched(ops,1)
        let n:int=next(batches)[0](2)
        let pairs=zip(["s"],ops)
        let (_,fnc)=next(pairs)
        let last:int=fnc(42)
    "#
    ));
}

#[test]
fn hidden_positional_and_keyword_constraints_cannot_be_bypassed() {
    let prefix = "fn prep(*,x:int)->int:x; let stages=[prep];";
    for expr in [
        "stages[0](1)",
        "let record=(prep,); record[0](1)",
        "for f in stages {f(1)}",
        "let ops={\"a\":prep}; for _,f in ops {f(1)}",
        "let f=next(iter(stages)); f(1)",
        "let (f,)=stages; f(1)",
        "let f=stages[0]; f(1)",
    ] {
        bad(&format!("{prefix} {expr}"), "keyword-only");
    }
    for expr in [
        "map(stages[0],[1])",
        "filter(stages[0],[1])",
        "sorted([1],key:stages[0])",
        "let f:fn(int)->int=stages[0]",
    ] {
        bad(&format!("{prefix} {expr}"), "positional callback");
    }
    ok(&format!("{prefix} stages[0](x:1)"));
    bad(
        "fn f(x:int,/)->int:x; let ops=[f]; ops[0](x:1)",
        "positional-only",
    );
    bad(
        "fn f(x:int,/)->int:x; let ops=[f]; ops[0](...:{\"x\":1})",
        "positional-only",
    );
}

#[test]
fn variadics_generic_functions_and_bound_receivers_survive_projection() {
    ok(r#"
        fn repeat<T>(x:T,y:T=x)->(T,T):(x,y)
        fn total(x:int,/,*xs:int, scale:int=1, **params:int)->int:(x+sum(xs))*scale+len(params)
        class Scorer { let weight=2 fn score(x:int,*,scale:int=self.weight)->int:x*scale }
        let ops=(repeat,total,Scorer().score)
        let clone,merge,score=ops
        let a:(int,int)=clone(2)
        let b:(bool,bool)=clone(true,false)
        let p:[(str,str)]=collect(map(clone,["yes"]))
        let r:int=merge(1,2,3,scale:2,a:3,x:2)
        let config={"scale":2,"bias":1}
        let inputs=[2,3,4]
        let z:int=merge(...inputs,...:config)
        let y:int=score(x:1)
        let scores:[int]=collect(map(score,[1]))
        let q={"sum":total}
        let n:int=q["sum"](1,2,3,more:2)
    "#);
    bad(
        "fn f<T>(x:T,y:T=x)->T:x; let fs=[f]; fs[0](1,true)",
        "expected type int",
    );
    bad(
        "fn f<T>(x:T)->T:x; let fs=[f]; let wrong:bool=fs[0](1)",
        "expected type bool",
    );
    bad(
        "fn f(*xs:int)->int:sum(xs); let fs=[f]; fs[0](1,false)",
        "expected type int",
    );
    bad(
        "fn f(**xs:int)->int:len(xs); let fs=[f]; fs[0](a:false)",
        "expected type int",
    );
}

#[test]
fn prelude_and_bound_method_policies_are_not_plain_function_signatures() {
    ok(r#"
        let functions=(range,zip,sorted,sum,map,iter,next,filter)
        let indices,combine,order,total,transform,open,take,keep=functions
        let source=combine(indices(3),[9,8,7],strict:true)
        let first:(int,int)=take(source)
        let ordered=order([3,5,4],reverse:true)
        let scores:Iterator<int>=transform(|x|x*2,open(ordered),strict:true)
        let t:int=total(scores,start:1)
        let last:int=take(keep((),scores),0)
        let d={"s":1}
        let bound=(d.get,"train,val".split)
        let k:int=bound[0]("s",1)
        let fields:[str]=bound[1](sep:",")
    "#);
    bad(
        "let fs=[map]; fs[0](str,[1],strict:1)",
        "expected type bool",
    );
    bad("let fs=[len]; fs[0](4)", "len requires");
    bad("let fs=[next]; fs[0]([4])", "iterator");
    bad(
        "let d={\"x\":1}; let fs=[d.get]; let x:int=fs[0](\"x\",false)",
        "expected type int",
    );
    bad(
        "extern c \"fixture\" {fn read(x:float)->int}; let fs=[read]; fs[0](1)",
        "exact type float",
    );
}

#[test]
fn alternatives_keep_correlated_call_modes_and_result_types() {
    ok(&format!(
        "{CHOICES} let fs=[scale,shift]; for f in fs {{let x:int=f(4); f(4,factor:2)}}"
    ));
    for expr in [
        "let fs=[scale,shift]; fs[0](4,2)",
        "let fs=if false:[scale] else:[shift]; fs[0](4,2)",
        "let fs=[scale,shift]; for f in fs {f(4,2)}",
        "let fs=[scale,shift]; let f=next(iter(fs)); f(4,2)",
        "let fs=[scale,shift]; let second=[fs[0]]; second[0](4,2)",
    ] {
        bad(&format!("{CHOICES} {expr}"), "keyword-only");
    }
    bad(
        &format!("{CHOICES} let fs=[scale,required]; fs[0](4)"),
        "missing required",
    );
    bad(
        &format!("{CHOICES} let fs=[scale,required]; map(fs[0],[4])"),
        "positional callback",
    );
    assert_eq!(
        result(
            "fn f(x:int,y:int=1)->int:x; fn g(x:int,*,y:int=1)->str:str(x); let fs=[f,g]; fs[0](1)"
        ),
        "int | str"
    );
    bad(
        "fn f(x:int)->int:x; fn g(y:int)->int:y; let fs=[f,g]; fs[0](x:1)",
        "unknown named",
    );
}

#[test]
fn inferred_mutation_preserves_call_modes_and_accepts_matching_replacements() {
    ok(&format!(
        r#"{CHOICES}
        let fs=[scale]
        fs[0]=scale
        fs[0]=other
        fs.push(other)
        fs.insert(0,other)
        fs[:]=[other]
        fs.extend([other])
        fs=[other]
        let d={{"a":scale}}
        d["a"]=other
        d.insert("b",other)
        d.update({{"c":other}})
        let n:int=d.setdefault("d",other)(4)
        let k:int=fs[0](4)
    "#
    ));
    for expr in [
        "let fs=[scale]; fs[0]=shift",
        "let fs=[scale]; fs=[shift]",
        "let fs=[scale]; fs[:]=[shift]",
        "let fs=[scale]; fs.push(shift)",
        "let fs=[scale]; fs.extend([shift])",
        "let fs=[scale]; fs.insert(0,shift)",
        "let fs=[scale]; let append=fs.append; append(shift)",
        "let fs={\"a\":scale}; fs.update({\"b\":shift})",
        "let fs={\"a\":scale}; fs.insert(\"b\",shift)",
        "let fs={\"a\":scale}; fs.setdefault(\"b\",shift)",
        "let fs=[scale]; let ptr=&fs; *ptr=[shift]",
        "let fs=[scale]; let ptr=&fs[0]; *ptr=shift",
    ] {
        bad(&format!("{CHOICES} {expr}"), "");
    }
}

#[test]
fn explicitly_typed_storage_exposes_only_the_positional_view() {
    ok(&format!(
        r#"{CHOICES}
        let ops=[scale,shift]
        let fixed:[fn(int)->int]=ops
        let registry:dict<str,fn(int)->int>={{"s":scale}}
        let through=registry["s"]
        let n:int=through(4)
        let pair:(fn(int)->int,fn(int)->int)=(scale,shift)
        let projections:[fn(int)->int]=[scale,shift]
        let nums:[int]=[f(1) for f in projections]
        fn apply(f:fn(int)->int,x:int)->int:f(x)
        let args=(scale,4)
        let y:int=apply(...args)
    "#
    ));
    bad(
        &format!("{CHOICES} let ops=[required]; let fixed:[fn(int)->int]=ops"),
        "expected type",
    );
    bad(
        &format!("{CHOICES} let fs:[fn(int)->int]=[scale]; fs[0](x:1)"),
        "positional",
    );
    bad(
        &format!("{CHOICES} let fs:[fn(int)->int]=[scale]; fs[0](1,2)"),
        "arguments",
    );
}

#[test]
fn analysis_exposes_rich_nested_signatures_only_on_the_tooling_channel() {
    let source = "fn predict<T>(x:T,*,bias:int=1)->T:x; pub let ops={\"f\":[predict]}; let first=ops[\"f\"][0]; first(4)";
    let info = ok(source);
    let literal = source.find('{').unwrap()..source.find('}').unwrap() + 1;
    let at = |table: &[(std::ops::Range<usize>, Type)]| {
        let ty = table
            .iter()
            .find(|(span, _)| *span == literal)
            .unwrap()
            .1
            .clone();
        let Type::Dict(_, values) = ty else { panic!() };
        let Type::Array(item) = *values else { panic!() };
        *item
    };
    assert!(matches!(at(&info.expr_types), Type::Function { .. }));
    let Type::Callable(value) = at(&info.callable_types) else {
        panic!()
    };
    assert!(value.is_ordinary());
    assert!(matches!(value.signature(), Type::Function { .. }));
    assert_eq!(value.type_parameters(), ["T"]);
    assert_eq!(value.parameter_specs()[1].kind, ParameterKind::KeywordOnly);
    assert!(value.parameter_specs()[1].optional);
}

#[test]
fn mixed_mutable_slots_and_explicit_dynamic_boundaries_do_not_erase_known_errors() {
    ok(&format!(
        r#"{CHOICES}
        let fs=[scale,shift]
        fs[0]=other
        fs[1]=shift
        fs.append(other)
        for f in fs {{ let n:int=f(1) }}
        let dynamic:any=required
        let assignments=[scale]
        assignments[0]=dynamic
        assignments.append(dynamic)
        let dict={{"score":scale}}
        dict["score"]=dynamic
        let open:any=assignments
        let n:any=open[0](arbitrary:1)
        let fixed:[fn(int)->int]=[dynamic]
    "#
    ));
    for expr in [
        "let fs=[scale,shift]; fs[0]=required",
        "let fs=[scale,shift]; fs.push(required)",
        "let fs=[scale]; fs[0]=if true:dynamic else:required",
        "let fs=[scale]; fs.append(if true:dynamic else:required)",
        "let fs=[scale]; fs=if true:[dynamic] else:[required]",
        "let fs=[scale]; fs[:]=[dynamic,required]",
        "let fs={\"s\":scale}; fs.update({\"s\":required,\"ok\":dynamic})",
    ] {
        bad(&format!("{CHOICES} let dynamic:any=other; {expr}"), "");
    }
}

#[test]
fn constructor_parameters_and_generic_results_recover_inferred_functions() {
    ok(&format!(
        r#"{SCALE}
        fn empty()->any:()
        fn id<T>(item:T)->T:item
        class Box<F> {{
            let transform:F=empty()
            fn init(f:F) {{self.transform=f}}
            fn get()->F:self.transform
        }}
        let b=Box(scale)
        let value:int=b.transform(3)
        let fromMethod:int=b.get()(3)
        let stage=id([scale])[0]
        let score:int=stage(x:4)
        let generic=id([id])[0]
        let a:int=generic(4)
        let b2:bool=generic(true)
        let through=id(id)
        let c:str=through("u")
        fn* items<T>(values:[T])->Iterator<T> {{ yield from values }}
        let ops=items([scale])
        let d:int=next(ops)(4)
    "#
    ));
    bad(
        "fn id<T>(x:T)->T:x; let ops=[id]; let n:bool=ops[0](4)",
        "expected type bool",
    );
}

#[test]
fn lambda_replacements_receive_inferred_parameter_context() {
    for expr in [
        "fs[0]=|x|x.upper()",
        "fs=[|x|x.upper()]",
        "fs.push(|x|x.upper())",
        "fs.insert(0,|x|x.upper())",
    ] {
        bad(&format!("let fs=[|x:int|x];{expr}"), "int has no member");
    }
    ok("let fs=[|x:int|x]; fs[0]=|x|x+1; fs.push(|x|x*2); fs=[|x|x+1]");
}

#[test]
fn otherwise_identical_type_errors_point_to_the_changed_slot() {
    let prefix = r#"
        fn f(x:int,y:int=2)->int:x+y
        fn g(x:int,y:int)->int:x+y
        fn kw(x:int,*,y:int=2)->int:x+y
        fn renamed(x:int,z:int=2)->int:x+z
        let fs=[f]
        let d={"f":[f]}
    "#;
    for (expr, reason) in [
        ("fs.append(g)", "parameter `y` must retain a default"),
        ("fs.extend([g])", "parameter `y` must retain a default"),
        ("d={\"f\":[g]}", "parameter `y` must retain a default"),
        ("d.update({\"f\":[kw]})", "found keyword-only"),
        ("fs.insert(0,renamed)", "expected parameter `y`, found `z`"),
        ("fs=[kw]", "found keyword-only"),
    ] {
        bad(&format!("{prefix}; {expr}"), reason);
    }
}

#[test]
fn polymorphic_leaves_do_not_capture_an_outer_substitution() {
    ok(r#"
        fn id<T>(x:T)->T:x
        fn keep<T>(f:T)->[T]:[f]
        fn consume<U>(callbacks:[fn(int)->U], x:int)->U:callbacks[0](x)
        fn convert(n:int,base:int=1)->str:str(n*base)
        let store=keep(id)
        let pair:(str,int)=(store[0]("a"),store[0](1))
        let wrapped=keep(keep)
        let ys:[bool]=wrapped[0](true)
        let callbacks=[convert]
        let text:str=consume(callbacks,4)
        let through=next(map(id,store))
        let answer:int=through(4)
    "#);
    bad(
        "fn id<T>(x:T)->T:x; fn keep<T>(f:T)->[T]:[f]; let fs=keep(id); let answer:bool=fs[0](1)",
        "expected type bool",
    );
    bad(
        "fn read<U>(fs:[fn(int)->U])->U:fs[0](1); fn convert(x:int,base:int=2)->str:str(x); let fs=[convert]; let n:int=read(fs)",
        "expected type int",
    );
}

#[test]
fn distinct_callable_alternatives_keep_their_modes_even_for_wide_joins() {
    let mut text = String::new();
    let mut names = Vec::new();
    for i in 0..256 {
        let name = format!("scale{i}");
        text.push_str(&format!(
            "fn {name}(x:int,*,bias{i}:int=1)->int:x+bias{i}\n"
        ));
        names.push(name);
    }
    text.push_str(&format!("let fs=[{}]; fs[0](2)", names.join(",")));
    let checked = ok(&text);
    assert_eq!(checked.expr_types.last().unwrap().1, Type::Int);
    let field = text.find("fs[0]").unwrap();
    let shape = checked
        .callable_types
        .iter()
        .find(|(site, _)| *site == (field..field + 5))
        .unwrap();
    assert!(matches!(&shape.1,Type::Union(choices) if choices.len()==256));
    assert!(check(&format!("{text}; fs[0](2,bias0:1)")).errors.len() == 64);
}

#[test]
fn type_budgets_cover_repeated_signatures_substitution_and_bound_dictionary_values() {
    assert_eq!(
        result(&format!("{SCALE} let fs=(scale,)*2047; fs[2046](1)")),
        "int"
    );
    assert_eq!(
        result(&format!("{SCALE} let fs=(scale,)*2048; fs[2046](1)")),
        "any"
    );
    bad(
        &format!("{SCALE} fn pair<T>(x:T)->(T,T):(x,x); let fs=(scale,)*1500; pair(fs)"),
        "size limit",
    );
    bad(
        &format!("{SCALE} let d={{\"key\":(scale,)*1500}}; let methods=(d.get,d.get)"),
        "size limit",
    );
}

#[test]
fn nested_generic_consumers_infer_input_before_callbacks_in_both_field_orders() {
    for (params, body, input) in [
        ("(fn(A)->B,A)", "v[0](v[1])", "(id,4)"),
        ("(A,fn(A)->B)", "v[1](v[0])", "(4,id)"),
        ("([fn(A)->B],[A])", "v[0][0](v[1][0])", "([id],[4])"),
    ] {
        let source = format!(
            "fn id<T>(x:T)->T:x; fn apply<A,B>(v:{params})->B:{body}; let bundle={input}; apply(bundle)"
        );
        assert_eq!(result(&source), "int", "{source}");
    }
}

#[test]
fn mixed_callable_outputs_are_never_discarded_during_consumer_inference() {
    let defs = "fn score(x:int,scale:int=2)->int:x*scale; fn text(x:int)->str:str(x); fn apply<U>(fs:[fn(int)->U])->U:fs[0](1); let ops=[score,text];";
    assert_eq!(result(&format!("{defs} apply(ops)")), "int | str");
    bad(
        &format!("{defs} let b:bool=apply(ops)"),
        "expected type bool",
    );
}

#[test]
fn nested_callback_arguments_are_inferred_after_plain_arguments_in_both_orders() {
    for (params, args) in [
        ("fs:[fn(A)->B],xs:[A]", "fs,[4]"),
        ("xs:[A],fs:[fn(A)->B]", "[4],fs"),
    ] {
        let source = format!(
            "fn id<T>(x:T)->T:x; fn apply<A,B>({params})->B:fs[0](xs[0]); let fs=[id]; apply({args})"
        );
        assert_eq!(result(&source), "int", "{source}");
    }
}
