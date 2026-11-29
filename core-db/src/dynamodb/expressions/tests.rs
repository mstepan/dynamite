use serde_json::{Value, json};

use super::{Bindings, Condition, Invalid, Item, Projection, Update};
use crate::dynamodb::normalize_item;

fn item(value: Value) -> Item {
    let mut item = serde_json::from_value(value).unwrap();
    normalize_item(&mut item).unwrap();
    item
}

fn bindings(values: Value) -> Bindings {
    Bindings::new(Default::default(), serde_json::from_value(values).unwrap())
}

fn condition(text: &str, values: Value, item: &Item) -> bool {
    let mut bindings = bindings(values);
    let condition = Condition::parse(text, &mut bindings).unwrap();
    bindings.finish().unwrap();
    condition.matches(item)
}

fn update(text: &str, values: Value, item: &mut Item) -> Result<Item, Invalid> {
    let mut bindings = bindings(values);
    let update = Update::parse(text, &mut bindings)?;
    bindings.finish()?;
    update.apply(item, true)?;
    Ok(update.project_changed(item))
}

#[test]
fn compares_exact_numbers_strings_and_binary_values() {
    let record = item(json!({"n":{"N":"10.01"},"s":{"S":"β"},"b":{"B":"/w=="}}));
    for (text, values, matches) in [
        ("n = :v", json!({":v":{"N":"10.010"}}), true),
        ("n <> :v", json!({":v":{"N":"10.010"}}), false),
        ("n <> :v", json!({":v":{"N":"10.1"}}), true),
        ("n < :v", json!({":v":{"N":"100"}}), true),
        ("n <= :v", json!({":v":{"N":"10.01"}}), true),
        ("n > :v", json!({":v":{"N":"10"}}), true),
        ("n >= :v", json!({":v":{"N":"100"}}), false),
        ("s > :v", json!({":v":{"S":"a"}}), true),
        ("b > :v", json!({":v":{"B":"AA=="}}), true),
        ("n < :v", json!({":v":{"S":"100"}}), false),
        ("x = :v", json!({":v":{"N":"1"}}), false),
        (
            "n BETWEEN :a AND :b",
            json!({":a":{"N":"-1"},":b":{"N":"10.01"}}),
            true,
        ),
        (
            "n BETWEEN :a AND :b",
            json!({":a":{"N":"11"},":b":{"N":"99"}}),
            false,
        ),
        (
            "n IN (:a, :b)",
            json!({":a":{"N":"5"},":b":{"N":"10.01"}}),
            true,
        ),
        ("n IN (:a)", json!({":a":{"N":"10"}}), false),
    ] {
        assert_eq!(condition(text, values, &record), matches, "{text}");
    }
}

#[test]
fn checks_existence_types_contains_prefixes_and_sizes() {
    let record = item(json!({
        "s":{"S":"café"},"n":{"N":"4"},"b":{"B":"AAEC"},"flag":{"BOOL":false},
        "nil":{"NULL":true},"doc":{"M":{"val":{"S":"nested"}}},
        "seq":{"L":[{"N":"1"},{"BOOL":true}]},"ss":{"SS":["abc"]},
        "ns":{"NS":["1"]},"bs":{"BS":["AA=="]}
    }));
    for (name, kind) in [
        ("s", "S"),
        ("n", "N"),
        ("b", "B"),
        ("flag", "BOOL"),
        ("nil", "NULL"),
        ("doc", "M"),
        ("seq", "L"),
        ("ss", "SS"),
        ("ns", "NS"),
        ("bs", "BS"),
    ] {
        assert!(condition(
            &format!("attribute_type({name}, :t)"),
            json!({":t":{"S":kind}}),
            &record
        ));
    }
    for (text, values, matches) in [
        (
            "attribute_exists(nil) AND NOT attribute_exists(x) OR attribute_exists(x)",
            json!({}),
            true,
        ),
        (
            "(attribute_exists(nil) OR attribute_exists(x)) AND attribute_exists(x)",
            json!({}),
            false,
        ),
        (
            "attribute_exists(doc.val) AND attribute_exists(seq[1]) AND attribute_not_exists(seq.x)",
            json!({}),
            true,
        ),
        ("attribute_type(x,:t)", json!({":t":{"S":"S"}}), false),
        ("begins_with(s,:v)", json!({":v":{"S":"caf"}}), true),
        ("begins_with(b,:v)", json!({":v":{"B":"AAE="}}), true),
        ("contains(b,:v)", json!({":v":{"B":"AQ=="}}), true),
        ("contains(b,:v)", json!({":v":{"B":"BA=="}}), false),
        ("contains(s,:v)", json!({":v":{"S":"fé"}}), true),
        ("contains(seq,:v)", json!({":v":{"BOOL":true}}), true),
        ("contains(seq,:v)", json!({":v":{"BOOL":false}}), false),
        ("contains(ss,:v)", json!({":v":{"S":"abc"}}), true),
        ("contains(ns,:v)", json!({":v":{"N":"1.0"}}), true),
        ("contains(bs,:v)", json!({":v":{"B":"AA=="}}), true),
        ("size(s) = :n", json!({":n":{"N":"5"}}), true),
        ("size(b) = :n", json!({":n":{"N":"3"}}), true),
        ("size(doc) = :n", json!({":n":{"N":"1"}}), true),
        ("size(seq) = :n", json!({":n":{"N":"2"}}), true),
        (
            "size(ss) = :n AND size(ns) = :n AND size(bs) = :n",
            json!({":n":{"N":"1"}}),
            true,
        ),
    ] {
        assert_eq!(condition(text, values, &record), matches, "{text}");
    }
}

#[test]
fn rejects_invalid_condition_syntax_and_bindings() {
    for (text, values) in [
        ("a = :unused", json!({})),
        ("a = :", json!({})),
        ("attribute_type(a,:v)", json!({":v":{"BOOL":true}})),
        ("attribute_type(a,:v)", json!({":v":{"S":"resource"}})),
        ("contains(a,a)", json!({})),
        ("a < b extra", json!({})),
        ("a + a", json!({})),
        ("a = a!", json!({})),
        ("a IN ()", json!({})),
    ] {
        assert!(
            Condition::parse(text, &mut bindings(values)).is_err(),
            "{text}"
        );
    }
    let too_many = format!("a IN ({})", ["b"; 101].join(","));
    assert!(Condition::parse(&too_many, &mut Bindings::default()).is_err());
    assert!(Condition::parse(&("NOT ".repeat(301) + "a = b"), &mut Bindings::default()).is_err());
    assert!(Condition::parse(&" ".repeat(4097), &mut Bindings::default()).is_err());
}

#[test]
fn projects_multiple_nested_paths_and_validates_overlaps() {
    let record = item(json!({
        "a":{"M":{"nested":{"L":[{"N":"1"},{"N":"2"},{"N":"3"}]}}},
        "b":{"S":"scalar"},"c":{"L":[{"S":"head"}]}
    }));
    let projection = Projection::parse(
        "a.nested[1], a.nested[0], a.nope, b.nope, c[9]",
        &mut Bindings::default(),
    )
    .unwrap();
    assert_eq!(
        projection.apply(&record),
        item(json!({"a":{"M":{"nested":{"L":[{"N":"1"},{"N":"2"}]}}}}))
    );
    for text in [
        "a, a.nested",
        "a.nested, a",
        "a[one]",
        "a.nested, a[0]",
        "missing",
        "7.b",
        "a[1",
        "a,",
        "#unknown",
    ] {
        assert!(
            Projection::parse(text, &mut Bindings::default()).is_err(),
            "{text}"
        );
    }
    assert!(
        Projection::parse(
            &("a".to_owned() + &".a".repeat(33)),
            &mut Bindings::default()
        )
        .is_err()
    );
}

#[test]
fn applies_updates_using_the_original_item_and_exact_decimal_arithmetic() {
    let mut record = item(json!({
        "a":{"N":"-10.01"},"b":{"N":"11.01"},"doc":{"M":{"val":{"S":"keep"}}},
        "seq":{"L":[{"N":"1"},{"N":"2"},{"N":"3"}]},"tags":{"SS":["a","b"]},
        "nums":{"NS":["1"]},"bytes":{"BS":["AA=="]}
    }));
    let updated = update(
        "REMOVE seq[0], doc.val SET b = a, c = if_not_exists(c,:zero) + b, d = b - a, seq[1] = :zero, seq[9] = :zero ADD a :delta, nums :numbers, flag :delta DELETE tags :tags, bytes :bytes",
        json!({":zero":{"N":"0"},":delta":{"N":"0.01"},":numbers":{"NS":["1","2"]},":tags":{"SS":["a"]},":bytes":{"BS":["AA=="]}}),
        &mut record,
    ).unwrap();
    let expected = item(json!({
        "a":{"N":"-10"},"b":{"N":"-10.01"},"c":{"N":"11.01"},"d":{"N":"21.02"},
        "seq":{"L":[{"N":"0"},{"N":"3"},{"N":"0"}]},"doc":{"M":{}},"tags":{"SS":["b"]},
        "nums":{"NS":["1","2"]},"flag":{"N":"0.01"}
    }));
    assert_eq!(record, expected);
    assert_eq!(updated["a"], expected["a"]);
    assert!(!updated.contains_key("bytes"));
    assert_eq!(
        updated["seq"],
        item(json!({"seq":{"L":[{"N":"0"},{"N":"3"}]}}))["seq"]
    );
}

#[test]
fn updates_nested_maps_and_appends_lists() {
    let mut record = item(json!({"doc":{"M":{"seq":{"L":[{"S":"first"}]}}}}));
    let updated = update(
        "SET doc.seq = list_append(if_not_exists(doc.seq,:empty), :tail), tags = if_not_exists(tags,:tags) ADD newset :tags DELETE absent :tags REMOVE nowhere",
        json!({":empty":{"L":[]},":tail":{"L":[{"S":"last"}]},":tags":{"SS":["x"]}}),
        &mut record,
    ).unwrap();
    assert_eq!(
        updated,
        item(json!({
            "doc":{"M":{"seq":{"L":[{"S":"first"},{"S":"last"}]}}},
            "tags":{"SS":["x"]},"newset":{"SS":["x"]}
        }))
    );
}

#[test]
fn rejects_invalid_update_syntax_and_operands() {
    for (text, values) in [
        ("", json!({})),
        ("SET a = :n SET b = :n", json!({":n":{"N":"1"}})),
        ("SET a = :n, a.b = :n", json!({":n":{"N":"1"}})),
        ("SET a :n", json!({":n":{"N":"1"}})),
        ("SET a = bogus(b)", json!({})),
        ("SET a = doc.missing", json!({})),
        ("SET a = list_append(:n,:n)", json!({":n":{"N":"1"}})),
        (
            "SET a = list_append(list_append(:seq,:seq),:seq)",
            json!({":seq":{"L":[]}}),
        ),
        (
            "SET a = :n + :s",
            json!({":n":{"N":"1"},":s":{"S":"wrong"}}),
        ),
        ("SET a = :n + :n", json!({":n":{"N":"9e125"}})),
        ("ADD doc.val :n", json!({":n":{"N":"1"}})),
        ("ADD a :n", json!({":n":{"S":"wrong"}})),
        ("ADD a :n", json!({":n":{"NS":["1"]}})),
        ("ADD a :n", json!({":n":{"N":"1"}})),
        ("DELETE a :n", json!({":n":{"N":"1"}})),
        ("SET absent.x = :n", json!({":n":{"N":"1"}})),
        ("SET doc.absent.x = :n", json!({":n":{"N":"1"}})),
        ("SET seq[0].x = :n", json!({":n":{"N":"1"}})),
        ("REMOVE absent.x", json!({})),
        ("SET doc[0] = :n", json!({":n":{"N":"1"}})),
        ("SET seq.a = :n", json!({":n":{"N":"1"}})),
    ] {
        let mut record = item(json!({"a":{"S":"scalar"},"doc":{"M":{}},"seq":{"L":[]}}));
        assert!(update(text, values, &mut record).is_err(), "{text}");
    }
}

#[test]
fn rejects_truncated_conditions_at_every_token_boundary() {
    for (tokens, values) in [
        (
            "NOT ( a < :n OR b > :n AND c = :n )",
            json!({":n":{"N":"1"}}),
        ),
        (
            "a BETWEEN :n AND :hi",
            json!({":n":{"N":"1"},":hi":{"N":"2"}}),
        ),
        ("a IN ( :n , :hi )", json!({":n":{"N":"1"},":hi":{"N":"2"}})),
        ("attribute_type ( a , :t )", json!({":t":{"S":"N"}})),
        ("begins_with ( a , :t )", json!({":t":{"S":"N"}})),
        ("contains ( a , :t )", json!({":t":{"S":"N"}})),
        ("size ( a ) = :n", json!({":n":{"N":"1"}})),
        ("attribute_exists ( a [ 0 ] )", json!({})),
    ] {
        let tokens = tokens.split_ascii_whitespace().collect::<Vec<_>>();
        for end in 0..tokens.len() {
            let prefix = tokens[..end].join(" ");
            assert!(
                Condition::parse(&prefix, &mut bindings(values.clone())).is_err(),
                "{prefix}"
            );
        }
    }
}

#[test]
fn rejects_truncated_update_actions_and_incomplete_projections() {
    for (tokens, values) in [
        (
            "SET a = if_not_exists ( b , :n ) + :n",
            json!({":n":{"N":"1"}}),
        ),
        ("SET a = :n - :n", json!({":n":{"N":"1"}})),
        ("SET a = list_append ( b , :seq )", json!({":seq":{"L":[]}})),
        ("DELETE a :tags", json!({":tags":{"SS":["x"]}})),
        ("ADD a :n", json!({":n":{"N":"1"}})),
    ] {
        let tokens = tokens.split_ascii_whitespace().collect::<Vec<_>>();
        for end in 0..tokens.len() {
            let prefix = tokens[..end].join(" ");
            // Before a suffix, a complete operand may be a valid assignment.
            if matches!(tokens.get(end), Some(&"+" | &"-" | &"(")) {
                continue;
            }
            assert!(
                Update::parse(&prefix, &mut bindings(values.clone())).is_err(),
                "{prefix}"
            );
        }
    }
    for text in ["a[", "a.", "a b", "a!"] {
        assert!(
            Projection::parse(text, &mut Bindings::default()).is_err(),
            "{text}"
        );
    }
}

#[test]
fn rejects_conditions_with_invalid_comparands() {
    for (text, values) in [
        ("a BETWEEN a AND b", json!({})),
        ("a BETWEEN b AND a", json!({})),
        (
            "a BETWEEN :a AND :b",
            json!({":a":{"N":"2"},":b":{"N":"1"}}),
        ),
        (
            "a BETWEEN :a AND :b",
            json!({":a":{"N":"2"},":b":{"BOOL":true}}),
        ),
        (
            "a BETWEEN :a AND :b",
            json!({":a":{"N":"2"},":b":{"S":"z"}}),
        ),
        ("a IN (a)", json!({})),
        ("a = a", json!({})),
        (":a < z", json!({":a":{"BOOL":true}})),
        ("z < :a", json!({":a":{"BOOL":true}})),
        ("begins_with(:n, a)", json!({":n":{"N":"1"}})),
        ("begins_with(a, :n)", json!({":n":{"N":"1"}})),
        ("a = :n", json!({":n":{"N":"nope"}})),
        ("a = :n", json!({":n":{"S":"x".repeat(400*1024+1)}})),
    ] {
        assert!(
            Condition::parse(text, &mut bindings(values)).is_err(),
            "{text}"
        );
    }
    let over = ["a=b"; 151].join(" OR ");
    assert!(Condition::parse(&over, &mut Bindings::default()).is_err());
    let many_updates = (0..301).map(|i| format!("f{i}=:n+:n")).collect::<Vec<_>>();
    let over_update_limit = format!("SET {}", many_updates.join(","));
    assert!(Update::parse(&over_update_limit, &mut bindings(json!({":n":{"N":"1"}}))).is_err());
    assert!(Update::parse("SET a = ? ", &mut Bindings::default()).is_err());
    let at_limit = format!("NOT {}", ["a=b"; 150].join(" OR "));
    assert!(Condition::parse(&at_limit, &mut Bindings::default()).is_ok());
}

#[test]
fn handles_incompatible_document_paths_and_condition_types() {
    let record = item(json!({"a":{"N":"1"},"b":{"M":{"x":{"S":"y"}}},"c":{"L":[]}}));
    let projection = Projection::parse("b[0],c.field", &mut Bindings::default()).unwrap();
    assert!(projection.apply(&record).is_empty());
    assert!(!condition("size(a) = :n", json!({":n":{"N":"1"}}), &record));
    assert!(!condition(
        "size(absent) = :n",
        json!({":n":{"N":"1"}}),
        &record
    ));
    assert!(!condition(
        "begins_with(a,:s)",
        json!({":s":{"S":"1"}}),
        &record
    ));
    assert!(!condition(
        "contains(a,:s)",
        json!({":s":{"S":"1"}}),
        &record
    ));
    assert!(condition("absent <> :n", json!({":n":{"N":"1"}}), &record));
}

#[test]
fn bounds_update_sizes_and_reports_invalid_input_paths() {
    let mut record = item(json!({"doc":{"M":{"a":{"S":"old"}}},"seq":{"L":[{"S":"one"}]}}));
    let large = "x".repeat(250 * 1024);
    let deep = (0..31).fold(json!({"BOOL":true}), |value, _| json!({"L":[value]}));
    for (text, values) in [
        ("SET doc.a = :v", json!({":v":deep})),
        ("SET a = :v, b = :v", json!({":v":{"S":large}})),
        (
            "SET a = list_append(:v, :v)",
            json!({":v":{"L":[{"S":large}]}}),
        ),
        ("SET a = list_append(absent, :v)", json!({":v":{"L":[]}})),
        ("SET a = list_append(seq, absent)", json!({})),
        ("SET a = :n + absent", json!({":n":{"N":"1"}})),
        ("SET a = if_not_exists(a,absent)", json!({})),
        ("SET doc.a = :n, doc.a.field = :n", json!({":n":{"N":"1"}})),
    ] {
        assert!(update(text, values, &mut record).is_err(), "{text}");
    }
}

#[test]
fn rejects_invalid_nested_document_values() {
    let too_deep = (0..32).fold(json!({"BOOL":true}), |value, _| json!({"L":[value]}));
    for invalid in [
        json!({"NULL":false}),
        json!({"L":[{"NULL":false}]}),
        json!({"M":{"a":{"NULL":false}}}),
        json!({"B":"not base64"}),
        json!({"BS":["not base64"]}),
        json!({"NS":["not numeric"]}),
        json!({"SS":[]}),
        too_deep,
    ] {
        let mut record: Item = serde_json::from_value(json!({"doc":invalid})).unwrap();
        assert!(normalize_item(&mut record).is_err(), "{invalid}");
    }
}

#[test]
fn invalid_binary_values_fail_binary_conditions() {
    let record: Item = serde_json::from_value(json!({"b":{"B":"invalid base64"}})).unwrap();
    let mut invalid_list: Item =
        serde_json::from_value(json!({"a":{"L":[{"NULL":false}]}})).unwrap();
    assert!(
        update(
            "SET b = list_append(a,:tail)",
            json!({":tail":{"L":[]}}),
            &mut invalid_list
        )
        .is_err()
    );
    assert!(!condition("size(b) = :n", json!({":n":{"N":"1"}}), &record));
    assert!(!condition("b < :b", json!({":b":{"B":"AA=="}}), &record));
    assert!(!condition(":b < b", json!({":b":{"B":"AA=="}}), &record));
}

#[test]
fn resolves_aliases_to_literal_attribute_names() {
    let mut bindings = Bindings::new([("#name".into(), "a.b".into())].into(), Item::new());
    let projection = Projection::parse("#name", &mut bindings).unwrap();
    bindings.finish().unwrap();
    let record = item(json!({"a.b":{"BOOL":true},"a":{"M":{"b":{"BOOL":false}}}}));
    assert_eq!(
        projection.apply(&record),
        item(json!({"a.b":{"BOOL":true}}))
    );
}

#[test]
fn remove_skips_missing_item_paths() {
    let update = Update::parse("REMOVE a.b", &mut Bindings::default()).unwrap();
    let mut record = Item::new();
    update.apply(&mut record, false).unwrap();
    assert!(record.is_empty());
}
