use std::collections::BTreeMap;

use super::{simplify_body, writes};

/// Simplifies `lines` with `tails` reading them and `params` as parameters.
fn run(lines: &[&str], tails: &[&str], params: &[&str]) -> (Vec<String>, Vec<String>) {
    let mut lines: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
    let mut tails: Vec<String> = tails.iter().map(|l| (*l).to_owned()).collect();
    let mut map = BTreeMap::new();
    for i in 0..lines.len() {
        map.insert(format!("node{i}"), i..i + 1);
    }
    simplify_body(&mut lines, &mut map, &mut tails, params, &|_| false);
    (lines, tails)
}

#[test]
fn an_alias_of_a_let_is_renamed_and_dropped() {
    let (lines, tails) = run(
        &["let a = 1.0;", "let b = a;", "let c = b * 2.0;"],
        &["c"],
        &[],
    );
    assert_eq!(lines, ["let a = 1.0;", "let c = a * 2.0;"]);
    assert_eq!(tails, ["c"]);
}

#[test]
fn an_alias_of_a_parameter_is_renamed() {
    let (lines, tails) = run(&["let a = p;", "let b = a + 1.0;"], &["b"], &["p"]);
    assert_eq!(lines, ["let b = p + 1.0;"]);
    assert_eq!(tails, ["b"]);
}

#[test]
fn an_alias_of_a_swizzle_keeps_the_swizzle() {
    let (lines, tails) = run(&["let a = p;", "let b = a.x * 2.0;"], &["b"], &["p"]);
    assert_eq!(lines, ["let b = p.x * 2.0;"]);
    assert_eq!(tails, ["b"]);
}

#[test]
fn an_alias_of_a_var_is_kept() {
    let (lines, tails) = run(
        &["var v = 1.0;", "let a = v;", "v = 2.0;", "let b = a;"],
        &["b"],
        &[],
    );
    assert_eq!(lines, ["var v = 1.0;", "let a = v;", "v = 2.0;"]);
    assert_eq!(tails, ["a"]);
}

#[test]
fn a_var_read_through_an_alias_keeps_its_assignment() {
    let source = ["var v = 1.0;", "let a = v;", "v += a;"];
    let (lines, _) = run(&source, &["v"], &[]);
    assert_eq!(lines, source);
}

#[test]
fn an_unread_pure_let_is_dropped_with_what_only_it_read() {
    let (lines, tails) = run(
        &[
            "let a = 1.0;",
            "let b = a * 2.0;",
            "let c = 3.0;",
            "let d = c;",
        ],
        &["c"],
        &[],
    );
    assert_eq!(lines, ["let c = 3.0;"]);
    assert_eq!(tails, ["c"]);
}

#[test]
fn an_unread_let_of_a_writing_call_is_kept() {
    let source = ["let a = atomicAdd(&counter, 1u);"];
    let (lines, _) = run(&source, &["1.0"], &[]);
    assert_eq!(lines, source);
}

#[test]
fn an_unread_let_of_a_pure_builtin_is_dropped() {
    let (lines, _) = run(&["let a = sin(x);", "let b = 2.0;"], &["b"], &["x"]);
    assert_eq!(lines, ["let b = 2.0;"]);
}

#[test]
fn an_unknown_call_is_kept_when_unread() {
    let source = ["let a = custom(x);"];
    let (lines, _) = run(&source, &["1.0"], &["x"]);
    assert_eq!(lines, source);
}

#[test]
fn shadowed_names_are_left_alone() {
    let source = [
        "var s = 0.0;",
        "let a = 1.0;",
        "{",
        "let a = 2.0;",
        "s = a;",
        "}",
        "let c = a;",
    ];
    let (lines, _) = run(&source, &["c"], &[]);
    assert_eq!(lines, source);
}

#[test]
fn a_name_read_only_in_a_nested_block_keeps_its_let() {
    let source = ["var s = 0.0;", "let a = 1.0;", "if (x) {", "s = a;", "}"];
    let (lines, _) = run(&source, &["s"], &["x"]);
    assert_eq!(lines, source);
}

#[test]
fn an_alias_read_in_a_loop_is_renamed_inside_it() {
    let (lines, _) = run(
        &[
            "var acc = 0.0;",
            "let a = p;",
            "for (var i: i32 = 0; i < 4; i++) {",
            "acc += a * f32(i);",
            "}",
        ],
        &["acc"],
        &["p"],
    );
    assert_eq!(
        lines,
        [
            "var acc = 0.0;",
            "for (var i: i32 = 0; i < 4; i++) {",
            "acc += p * f32(i);",
            "}"
        ]
    );
}

#[test]
fn a_compound_assignment_reads_its_alias() {
    let (lines, _) = run(&["let a = p;", "v += a;"], &["v"], &["p"]);
    assert_eq!(lines, ["v += p;"]);
}

#[test]
fn a_name_in_a_member_access_is_not_a_read() {
    let (lines, _) = run(&["let a = 1.0;", "let b = s.a;"], &["b"], &["s"]);
    assert_eq!(lines, ["let b = s.a;"]);
}

#[test]
fn a_write_inside_a_group_function_is_a_write() {
    assert!(writes("fn f(p: ptr<function, f32>) { *p = 1.0; }", &|_| {
        false
    }));
    assert!(writes(
        "fn f() -> f32 { var x = 1.0; x += 1.0; return x; }",
        &|_| false
    ));
    assert!(writes("fn f() { atomicAdd(&a, 1u); }", &|_| false));
    assert!(writes("fn f() { workgroupBarrier(); }", &|_| false));
    assert!(!writes(
        "fn f(a: f32) -> f32 { let b = a * 2.0; return b; }",
        &|_| false
    ));
    assert!(!writes(
        "fn f(a: f32) -> bool { return a == 1.0; }",
        &|_| false
    ));
}

#[test]
fn a_call_to_a_group_is_dropped_only_when_the_group_is_pure() {
    let source = "let a = \u{1}3\u{1}(x);";
    let mut map = BTreeMap::new();
    map.insert("node0".to_owned(), 0..1);
    for (pure, expected) in [(false, source), (true, "")] {
        let mut lines = vec![source.to_owned()];
        let mut tails = vec!["1.0".to_owned()];
        simplify_body(&mut lines, &mut map, &mut tails, &["x"], &|name| {
            pure && name == "\u{1}3\u{1}"
        });
        assert_eq!(lines.first().map_or("", String::as_str), expected);
    }
}

#[test]
fn a_select_of_a_constant_condition_is_its_chosen_operand() {
    let (lines, tails) = run(
        &[
            "let a = f(p);",
            "let b = g(p) + 1.0;",
            "let c = select(a, b, true);",
            "let d = select(a, b, false) * 2.0;",
            "let e = select(a, b + a, true) * 2.0;",
        ],
        &["c", "d", "e"],
        &["p"],
    );
    assert_eq!(
        lines,
        [
            "let a = f(p);",
            "let b = g(p) + 1.0;",
            "let d = a * 2.0;",
            "let e = (b + a) * 2.0;"
        ]
    );
    assert_eq!(tails, ["b", "d", "e"]);
}

#[test]
fn a_select_whose_chosen_operand_takes_its_type_from_the_other_is_kept() {
    for operand in ["1", "-1", "(1 + 2)", "vec2(1, 2)", "min(1, 2)"] {
        let source = [format!("let c = select(p, {operand}, true);")];
        let source = source.each_ref().map(String::as_str);
        let (lines, _) = run(&source, &["c"], &["p"]);
        assert_eq!(lines, source);
    }
    let (lines, _) = run(
        &["let c = select(p, vec2f(1, 2), true);"],
        &["c * c"],
        &["p"],
    );
    assert_eq!(lines, ["let c = vec2f(1, 2);"]);
}

#[test]
fn a_select_whose_other_operand_has_an_effect_is_kept() {
    let source = ["let c = select(atomicAdd(&count, 1), p, true);"];
    let (lines, _) = run(&source, &["c"], &["p"]);
    assert_eq!(lines, source);
}

#[test]
fn a_select_of_a_condition_is_kept() {
    let source = [
        "let c = select(p, q, p > q);",
        "let d = select(p, q, alltrue);",
    ];
    let (lines, _) = run(&source, &["c", "d"], &["p", "q"]);
    assert_eq!(lines, source);
}
