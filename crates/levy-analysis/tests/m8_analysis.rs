use levy_analysis::{analyze_checked, build_stack_plan, type_needs_stack};
use levy_diag::SourceMap;
use levy_sema::analyze;
use std::path::PathBuf;

fn temp_source(name: &str, src: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("levy-analysis-tests-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}.levy", name));
    std::fs::write(&path, src).unwrap();
    path
}

fn analysis_diags(name: &str, src: &str) -> (levy_sema::CheckedProgram, Vec<levy_diag::Diagnostic>) {
    let path = temp_source(name, src);
    let mut sm = SourceMap::new();
    let checked = analyze(&path, &mut sm);
    assert!(
        checked.diagnostics.iter().all(|d| d.code != "E1009"),
        "unexpected not-implemented diagnostic in test source: {:?}",
        checked.diagnostics.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>()
    );
    let diags = analyze_checked(&checked);
    (checked, diags)
}

#[test]
fn stack_plan_assigns_distinct_stacks_to_nonfixed_locals() {
    let src = r#"
struct Bag { tag: i32, items: [+]i32 }
fn build(n: i64) -> [+]i32 {
    var out: [+]i32 = [];
    var scratch: [+]i32 = [];
    for i in 0..n { scratch.push(i as i32); }
    out.append(&scratch);
    return out;
}
fn main() {
    var a: [+]i32 = [1, 2];
    let b = build(3);
    let c: i32 = 7;
    var bag = Bag { tag: 1, items: [4, 5] };
    bag.items.push(6);
    a.push(c);
    let done = b.len + a.len;
}
"#;
    let (checked, diags) = analysis_diags("stack_plan", src);
    assert!(diags.is_empty(), "unexpected diagnostics: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());
    let plan = build_stack_plan(&checked);
    assert!(plan.n_stacks >= 5, "expected static stacks for non-fixed locals, got {}", plan.n_stacks);
    let mut local_stacks = std::collections::HashSet::new();
    let mut nonfixed = 0;
    for (id, local) in checked.locals.iter().enumerate() {
        let needs = type_needs_stack(&checked, &local.ty);
        if needs && local.fn_node.is_some() {
            let sid = plan
                .local_stacks
                .get(&(id as u32))
                .copied()
                .expect("non-fixed local should receive a stack id");
            local_stacks.insert(sid);
            nonfixed += 1;
        }
        if !needs && local.name == "c" {
            assert!(plan.local_stacks.get(&(id as u32)).is_none());
        }
    }
    assert!(nonfixed >= 4, "expected several non-fixed locals, found {}", nonfixed);
    assert_eq!(local_stacks.len(), nonfixed, "each non-fixed local gets its own stack id");
}

#[test]
fn root_analysis_allows_growth_with_live_view() {
    let src = r#"
fn main() {
    var a: [+]i32 = [1, 2];
    let p = &a[1];
    let s: [:]i32 = &a;
    a.push(3);
    a.append([4, 5]);
    let x = *p;
    s[0] = x;
}
"#;
    let (_, diags) = analysis_diags("grow_live_view", src);
    assert!(diags.is_empty(), "growth must preserve refs/slices: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());
}

#[test]
fn root_analysis_reports_e0104_for_grow_and_growshrink_shrink() {
    let grow = r#"
fn main() {
    var items: [+]i32 = [1, 2, 3];
    let head = items[..2];
    items.clear();
    let x = head[0];
}
"#;
    let (_, diags) = analysis_diags("shrink_grow", grow);
    assert!(diags.iter().any(|d| d.code == "E0104"), "expected E0104, got {:?}", diags.iter().map(|d| d.code.clone()).collect::<Vec<_>>());

    let growshrink = r#"
fn main() {
    var m: [+-]i32 = [1, 2, 3];
    let p = &m[2];
    m.pop();
    let x = *p;
}
"#;
    let (_, diags) = analysis_diags("shrink_growshrink", growshrink);
    assert!(diags.iter().any(|d| d.code == "E0104"), "expected E0104 for [+-] shrink, got {:?}", diags.iter().map(|d| d.code.clone()).collect::<Vec<_>>());
}

#[test]
fn root_analysis_reports_r1_r2_r4_r6_diagnostics() {
    let outlives = r#"
fn main() {
    var view: [:]i32 = [1];
    if true {
        var buf: [+]i32 = [1, 2];
        view = buf[..];
    }
    let x = view[0];
}
"#;
    let (_, diags) = analysis_diags("outlives", outlives);
    assert!(diags.iter().any(|d| d.code == "E0101"), "expected E0101, got {:?}", diags.iter().map(|d| d.code.clone()).collect::<Vec<_>>());

    let temp_view = r#"
fn make() -> [+]i32 {
    var a: [+]i32 = [1];
    return a;
}
fn main() {
    let s = make()[..];
    let x = s[0];
}
"#;
    let (_, diags) = analysis_diags("temp_view", temp_view);
    assert!(diags.iter().any(|d| d.code == "E0101"), "expected E0101 for temp view, got {:?}", diags.iter().map(|d| d.code.clone()).collect::<Vec<_>>());

    let store_ref = r#"
struct Holder { r: &i32 }
fn main() {
    var stack: [+-]i32 = [1, 2, 3];
    let top_ref = &stack[2];
    let h = Holder { r: top_ref };
    let x = *h.r;
}
"#;
    let (_, diags) = analysis_diags("store_ref", store_ref);
    assert!(diags.iter().any(|d| d.code == "E0107"), "expected E0107, got {:?}", diags.iter().map(|d| d.code.clone()).collect::<Vec<_>>());

    let recursive = r#"
recursive fn walk(n: i64) -> i64 {
    var scratch: [+]i64 = [];
    if n <= 0 { return 0; }
    scratch.push(n);
    return scratch[0] + walk(n - 1);
}
fn main() { let x = walk(3); }
"#;
    let (_, diags) = analysis_diags("recursive_local", recursive);
    assert!(diags.iter().any(|d| d.code == "E0503"), "expected E0503, got {:?}", diags.iter().map(|d| d.code.clone()).collect::<Vec<_>>());

    let recursive_store = r#"
struct Holder { r: &i32 }
recursive fn walk(n: i64, out: &Holder) {
    var x: i32 = 1;
    if n > 0 { walk(n - 1, &Holder { r: &x }); }
}
fn main() {}
"#;
    let (_, diags) = analysis_diags("recursive_store", recursive_store);
    assert!(diags.iter().any(|d| d.code == "E0503"), "expected E0503 for recursive ref store, got {:?}", diags.iter().map(|d| d.code.clone()).collect::<Vec<_>>());
}

#[test]
fn return_ref_to_parameter_is_allowed_but_local_return_is_rejected() {
    let ok = r#"
fn first(a: &[+]i32) -> &i32 { &a[0] }
fn main() {
    var a: [+]i32 = [7, 8];
    let r = first(&a);
    let x = *r;
}
"#;
    let (_, diags) = analysis_diags("return_param_ref", ok);
    assert!(diags.is_empty(), "caller-rooted returned ref must be accepted: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());

    let bad = r#"
fn make() -> &i32 {
    var x: i32 = 1;
    &x
}
fn main() { let r = make(); }
"#;
    let (_, diags) = analysis_diags("return_local_ref", bad);
    assert!(diags.iter().any(|d| d.code == "E0101"), "tail return of local ref must be E0101: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());

    let temp_addr = r#"
fn make() -> i32 { 4 }
fn main() {
    let r = &make();
    let x = *r;
}
"#;
    let (_, diags) = analysis_diags("addr_temp", temp_addr);
    assert!(diags.iter().any(|d| d.code == "E0101"), "address of call rvalue must be E0101: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());
}

#[test]
fn view_borrowed_through_reference_tracks_ultimate_root() {
    let src = r#"
fn main() {
    var a: [+]i32 = [1, 2, 3];
    let r: &[+]i32 = &a;
    let p = &r[1];
    a.clear();
    let x = *p;
}
"#;
    let (_, diags) = analysis_diags("ref_root_shrink", src);
    assert!(diags.iter().any(|d| d.code == "E0104"), "shrink through a reference while derived view live must be E0104: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());
}

#[test]
fn balanced_truncate_allows_pre_mark_views_but_rejects_post_mark_views() {
    let ok = r#"
fn main() {
    var a: [+-]i32 = [1, 2, 3];
    let p = &a[1];
    let mark = a.len;
    a.push(4);
    a.truncate(mark);
    let x = *p;
}
"#;
    let (_, diags) = analysis_diags("balanced_truncate_ok", ok);
    assert!(!diags.iter().any(|d| d.code == "E0104"), "balanced truncate restoring entry len must allow earlier views: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());

    let bad = r#"
fn main() {
    var a: [+-]i32 = [1, 2, 3];
    let mark = a.len;
    a.push(4);
    let p = &a[3];
    a.truncate(mark);
    let x = *p;
}
"#;
    let (_, diags) = analysis_diags("balanced_truncate_bad", bad);
    assert!(diags.iter().any(|d| d.code == "E0104"), "view created after mark is invalidated by balanced truncate: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());
}

#[test]
fn growshrink_array_handle_can_be_stored_but_element_view_still_rejected() {
    let ok = r#"
struct Ctx { scratch: &[+-]i64 }
fn main() {
    var scratch: [+-]i64 = [1, 2];
    let ctx = Ctx { scratch: &scratch };
    ctx.scratch.push(3);
    let len = ctx.scratch.len;
    ctx.scratch.truncate(2);
    let n = ctx.scratch.len;
}
"#;
    let (_, diags) = analysis_diags("ctx_handle_store_ok", ok);
    assert!(!diags.iter().any(|d| d.code == "E0107"), "storing the array handle itself is permitted: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());

    let bad = r#"
struct Ctx { scratch: &[+-]i64 }
fn main() {
    var scratch: [+-]i64 = [1, 2];
    let ctx = Ctx { scratch: &scratch };
    let p = &ctx.scratch[1];
    ctx.scratch.pop();
    let x = *p;
}
"#;
    let (_, diags) = analysis_diags("ctx_handle_shrink", bad);
    assert!(diags.iter().any(|d| d.code == "E0104"), "shrinking through a stored array handle must still detect live element views: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());
}

#[test]
fn element_assignment_is_not_treated_as_array_reassignment_shrink() {
    let src = r#"
fn main() {
    var outer: [+][+]i32 = [];
    var inner1: [+]i32 = [1, 2];
    var inner2: [+]i32 = [10, 20];
    outer.push(copy(inner1));
    outer.push(copy(inner2));
    let p = &outer[0][1];
    outer[0][1] = 5;
    let x = *p;
}
"#;
    let (_, diags) = analysis_diags("element_assign", src);
    assert!(!diags.iter().any(|d| d.code == "E0104"), "assigning an element does not shrink the owning array: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());
}

#[test]
fn copy_of_temporary_slice_still_rejects_escape() {
    let src = r#"
fn make() -> [+]i32 { [1, 2] }
fn main() {
    let s = copy(make()[..]);
    let x = s[0];
}
"#;
    let (_, diags) = analysis_diags("copy_temp_slice", src);
    assert!(diags.iter().any(|d| d.code == "E0101"), "copy(slice) is shallow and must not launder a temporary view: {:?}", diags.iter().map(|d| (&d.code, &d.message)).collect::<Vec<_>>());
}
