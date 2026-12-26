use super::*;

/// A cycle whose collection time and traversal count are both observable.
struct Watch {
    next: RefCell<Option<Rc<Watch>>>,
    visits: Cell<usize>,
    cleared: Rc<Cell<usize>>,
}

impl Trace for Watch {
    fn visit(&self, visit: &mut Visit<'_>) {
        self.visits.set(self.visits.get() + 1);
        if let Some(next) = &*self.next.borrow() {
            visit(next.clone());
        }
    }

    fn clear(&self) {
        self.next.borrow_mut().take();
        self.cleared.set(self.cleared.get() + 1);
    }
}

fn cycle(heap: &Heap, remaining: usize) -> Rc<Watch> {
    let watch = Rc::new(Watch {
        next: RefCell::new(None),
        visits: Cell::new(0),
        cleared: Rc::new(Cell::new(0)),
    });
    watch.next.replace(Some(watch.clone()));
    heap.track(&watch);
    for _ in remaining..heap.quiet_ticks() {
        heap.safepoint();
    }
    watch
}

#[test]
fn a_copy_batch_charges_each_root_and_reuses_one_successful_trial() {
    let heap = Heap::default();
    let first = cycle(&heap, 2);
    let cleared = first.cleared.clone();
    let roots: Vec<_> = (0..3 * Heap::PERIOD + 5)
        .map(|_| {
            let node = Rc::new(Watch {
                next: RefCell::new(None),
                visits: Cell::new(0),
                cleared: cleared.clone(),
            });
            node.next.replace(Some(node.clone()));
            node
        })
        .collect();
    heap.track_rooted(roots.iter());
    assert_eq!(first.visits.get(), 1);
    assert_eq!(heap.quiet_ticks(), Heap::PERIOD - 3);
    assert_eq!(cleared.get(), 0);
    let expected = roots.len() + 1;
    drop(first);
    drop(roots);
    heap.collect();
    assert_eq!(cleared.get(), expected);
}

#[test]
fn registering_rooted_copies_still_collects_unreachable_cycles_on_time() {
    let heap = Heap::default();
    let held = cycle(&heap, 7);
    let pending = cycle(&heap, 2).cleared.clone();
    heap.track_rooted([&held, &held].into_iter());
    assert_eq!(pending.get(), 0);
    heap.track_rooted(std::iter::once(&held));
    assert_eq!(pending.get(), 1);
    assert_eq!(heap.quiet_ticks(), Heap::PERIOD - 1);
}

#[test]
fn reuse_is_confined_to_one_pure_reduction_and_ticks_remain_exact() {
    let heap = Heap::default();
    let live = cycle(&heap, 3);
    let cleared = live.cleared.clone();
    {
        let mut pass = heap.scalar_pass();
        for i in 0..=2 * Heap::PERIOD {
            pass.poll();
            assert_eq!(pass.probe(3, || None::<usize>), None);
            assert_eq!(pass.probe(3, || Some(i)), Some(i));
        }
        assert_eq!(heap.quiet_ticks(), Heap::PERIOD - 1);
        assert_eq!(live.visits.get(), 1);
        assert_eq!(cleared.get(), 0);
    }
    drop(live);
    let mut next = heap.scalar_pass();
    for _ in 1..Heap::PERIOD {
        next.poll();
    }
    assert_eq!(cleared.get(), 0);
    next.poll();
    assert_eq!(cleared.get(), 1);
}

#[test]
fn a_trial_never_releases_garbage_early_or_advances_an_unsafe_row() {
    for budget in 0..=3 {
        let heap = Heap::default();
        let cleared = cycle(&heap, budget).cleared.clone();
        let mut pass = heap.scalar_pass();
        for _ in 0..budget {
            pass.poll();
            assert!(pass.probe(3, || Some(11)).is_none());
            assert_eq!(cleared.get(), 0);
        }
        pass.poll();
        assert_eq!(cleared.get(), 1);
        assert_eq!(heap.quiet_ticks(), Heap::PERIOD - 1);
    }
}

#[test]
fn an_overdue_reentrant_collection_resets_at_the_next_poll() {
    struct Reenter {
        owner: Weak<Heap>,
        next: RefCell<Option<Rc<Reenter>>>,
        ticks: usize,
    }
    impl Trace for Reenter {
        fn visit(&self, visit: &mut Visit<'_>) {
            if let Some(node) = &*self.next.borrow() {
                visit(node.clone());
            }
        }
        fn clear(&self) {
            self.next.borrow_mut().take();
            let heap = self.owner.upgrade().unwrap();
            for _ in 0..self.ticks {
                heap.safepoint();
            }
        }
    }

    for ticks in [Heap::PERIOD, Heap::PERIOD + 7, Heap::PERIOD * 2] {
        let heap = Rc::new(Heap::default());
        let reenter = Rc::new(Reenter {
            owner: Rc::downgrade(&heap),
            next: RefCell::new(None),
            ticks,
        });
        reenter.next.replace(Some(reenter.clone()));
        heap.track(&reenter);
        drop(reenter);
        heap.collect();
        assert_eq!(heap.ticks.get(), ticks);
        let mut pass = heap.scalar_pass();
        pass.poll();
        assert_eq!(heap.quiet_ticks(), Heap::PERIOD - 1);
    }
}

#[test]
fn an_ordinary_callback_invalidates_the_reachability_trial_before_it_runs() {
    struct Release {
        owner: RefCell<Option<Rc<Watch>>>,
        remaining: Cell<i64>,
    }
    impl foreign::ForeignValue for Release {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn get_member(&self, _: &str) -> Result<Value, String> {
            unreachable!()
        }
        fn set_member(&self, _: &str, _: Value) -> Result<(), String> {
            unreachable!()
        }
        fn display(&self) -> String {
            "release".to_string()
        }
        fn call(&self, _: CallArgs) -> Result<Value, String> {
            self.owner.borrow_mut().take();
            let n = self.remaining.get();
            self.remaining.set(n - 1);
            Ok(Value::Int(n))
        }
    }

    let vm = Interpreter::default();
    let session = &vm.session;
    let live = cycle(&session.heap, 2);
    let cleared = live.cleared.clone();
    let callback = Value::Foreign(Rc::new(Release {
        owner: RefCell::new(Some(live)),
        remaining: Cell::new(4),
    }));
    let source = Value::Iterator(Rc::new(RefCell::new(NativeIterator::Until(Box::new((
        callback,
        Value::Int(0),
    ))))));
    let output = session.aggregate(
        Builtin::Sum,
        CallArgs::positional([source]),
        &Source::synthetic("release.u"),
        &(0..0),
    );
    assert!(matches!(output, Ok(Value::Int(10))));
    assert_eq!(cleared.get(), 1);
}
