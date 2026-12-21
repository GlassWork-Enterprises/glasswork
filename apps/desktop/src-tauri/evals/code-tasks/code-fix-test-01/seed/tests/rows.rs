use rowstats::{count_filled_rows, total};

#[test]
fn empty_rows_do_not_count() {
    let rows = vec![vec![4, 5], vec![], vec![6], vec![]];
    assert_eq!(count_filled_rows(&rows), 2);
}

#[test]
fn total_adds_every_value() {
    let rows = vec![vec![4, 5], vec![], vec![6]];
    assert_eq!(total(&rows), 15);
}
