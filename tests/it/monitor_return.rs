//! Tests for `jff_wm::feature::monitor_return`.

use jff_wm::feature::monitor_return::slot;

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn a_monitor_that_returns_gets_its_place_back() {
    let order = names(&["left", "middle", "right"]);
    assert_eq!(slot(&order, &names(&["middle", "right"]), "left"), 0);
    assert_eq!(slot(&order, &names(&["left", "right"]), "middle"), 1);
    assert_eq!(slot(&order, &names(&["left", "middle"]), "right"), 2);
    assert_eq!(slot(&order, &names(&["right"]), "left"), 0);
    assert_eq!(slot(&order, &[], "middle"), 0);
}

#[test]
fn a_new_monitor_goes_last() {
    assert_eq!(slot(&names(&["a"]), &names(&["a"]), "b"), 1);
}
