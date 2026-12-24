use super::*;

const FILE: &str = "pairs.u";

fn cursor(vm: &mut Interpreter, text: &str) -> Rc<RefCell<NativeIterator>> {
    let ast = u_syntax::parse(FILE, text).unwrap();
    let Value::Iterator(rows) = vm.run(&ast, FILE, text).unwrap() else {
        panic!("expected a cursor")
    };
    rows
}

fn project(session: &Session, rows: &RefCell<NativeIterator>) -> Option<Scalar> {
    let state = rows.borrow();
    let NativeIterator::Generator(stream) = &*state else {
        panic!("expected a projection")
    };
    assert!(stream.projection.is_some());
    session.projected_scalar(stream, &session.heap.scalar_pass())
}

#[test]
fn projected_zip_charges_whole_rows_including_filtered_pairs() {
    for strict in [true, false] {
        let mut vm = Interpreter::default();
        let rows = cursor(
            &mut vm,
            &format!(
                "let left=range(0,15,2); let right=reversed([4,3,2,1]); \
             (x*y for x,y in zip(left,right,strict:{strict}) if x>0)"
            ),
        );
        let session = &vm.session;
        let Value::Iterator(right) = session.env.get("right").unwrap() else {
            panic!()
        };
        let advance = || project(session, &rows);
        let budget = session.heap.quiet_ticks();
        {
            let _held = right.borrow();
            assert!(advance().is_none());
        }
        {
            let _deep = session.reserve_depth(NESTING_LIMIT - 3).unwrap();
            assert!(advance().is_none());
        }
        assert_eq!(session.heap.quiet_ticks(), budget);
        assert!(matches!(advance(), Some(Scalar::Int(4))));
        assert_eq!(session.heap.quiet_ticks(), budget - 6);
        while session.heap.quiet_ticks() > 2 {
            session.heap.safepoint();
        }
        assert!(advance().is_none());
        assert_eq!(session.heap.quiet_ticks(), 2);
        session.heap.collect();
        assert!(matches!(advance(), Some(Scalar::Int(12))));
        while session.heap.quiet_ticks() > 3 {
            session.heap.safepoint();
        }
        assert!(matches!(advance(), Some(Scalar::Int(24))));
        assert_eq!(session.heap.quiet_ticks(), 0);
    }
}

#[test]
fn failed_pair_probes_do_not_spend_ticks_or_consume_inputs() {
    for expr in [
        "(x/y for x,y in zip(a,[0]))",
        "(x for x,y in zip(a,[\"opaque\"]))",
        "(x for x,y in zip(a,range(0),strict:true))",
        "(x*10+y for x,y in zip(a,a))",
        "(x*10+y for x,y in zip(a,range(3),range(2)))",
    ] {
        let mut vm = Interpreter::default();
        let rows = cursor(&mut vm, &format!("let a=range(1,3); {expr}"));
        let session = &vm.session;
        let Value::Iterator(left) = session.env.get("a").unwrap() else {
            panic!()
        };
        let budget = session.heap.quiet_ticks();
        assert!(project(session, &rows).is_none(), "{expr}");
        assert_eq!(session.heap.quiet_ticks(), budget, "{expr}");
        assert_eq!(left.borrow_mut().advance_range(), Some(1), "{expr}");
    }
}

#[test]
fn pair_reducers_preserve_aliases_errors_partial_consumption_and_live_captures() {
    for (text, expected) in [
        (
            r#"let a=range(6)
let b=range(10,16)
let z=zip(a,b,strict:true)
let found=any_of(x+y>=14 for x,y in z)
(found,next(a),next(z),next(b))"#,
            "(true, 3, (4, 13), 14)",
        ),
        (
            r#"let x=range(7)
let first=sum(a*10+b for a,b in zip(x,x))
let y=range(7)
let second=sum(map(|a,b|a*10+b, y, y))
(first,second,x.next(),y.next())"#,
            "(69, 69, None, None)",
        ),
        (
            r#"let x=range(8); let y=range(3)
let fail=try {sum(a*b for a,b in zip(x,y,strict:true)); false} except as e {e.contains("shorter")}
let u=range(2); let v=range(5)
let fail2=try {sum(map(|a,b|a+b,u,v,strict:true)); false} except as e {e.contains("longer")}
(fail,x.next(),y.next(),fail2,u.next(),v.next())"#,
            "(true, Some(4), None, true, None, Some(3))",
        ),
        (
            r#"let x=range(1,5); let y=iter([2,0,3,4])
let gen=(a/b for a,b in zip(x,y))
let fail=try {sum(gen); false} except as e {e.contains("zero")}
let m=map(|a:int,b:int|a/b,range(1,5),[2,0,1,2])
let fail2=try {sum(m); false} except as e {e.contains("zero")}
(fail,x.next(),y.next(),gen.next(),fail2,collect(m))"#,
            "(true, Some(3), Some(3), None, true, [3, 2])",
        ),
        (
            r#"let xs=[1.5,2.0,3.25]; let ys=[4.0,1.5,2.0]; let scale=2.0
let score=sum(x*y*scale for x,y in zip(xs,ys) if x>1.0)
let wide=sum(map(|i:float,j:float|i*j, [1,2,3], [4,5,6]))
(score,wide)"#,
            "(31, 32)",
        ),
        (
            r#"let factor=1
fn* source()->Iterator<int> { for i in range(1,5) {factor=i; yield i} }
let a=sum(x*y*factor for x,y in zip(range(1,5),source()))
let b=sum(map(|x,y|x*y*factor,range(1,5),source()))
(a,b)"#,
            "(100, 100)",
        ),
    ] {
        let ast = u_syntax::parse(FILE, text).unwrap();
        let info = u_types::analyze(&ast, FILE, text, &[], &HashMap::new());
        assert!(info.errors.is_empty(), "{:?}", info.errors);
        for engine in [Engine::Interpreter, Engine::Auto] {
            let mut vm = Interpreter::default();
            vm.set_engine(engine);
            vm.set_expression_types(HashMap::from([(FILE.into(), info.expr_types.clone())]));
            assert_eq!(
                vm.run(&ast, FILE, text).unwrap().to_string(),
                expected,
                "{engine:?}: {text}"
            );
        }
    }
}
